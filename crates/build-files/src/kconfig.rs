//! Reads the options of Linux, U-Boot and the projects made like them: which ones exist, what each one
//! needs, and which others it turns on. It says which conditions are possible: `CONFIG_X86_32` and
//! `CONFIG_X86_64` are never both `y`.
//!
//! Only the limits of each option are known. They are too wide sometimes, never too narrow: a condition
//! that is said to be impossible is.

mod settled;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

use crate::Place;
use crate::conditions::{Allowed, Conditions, Test, Unknown, UnknownId, Values, When};
use crate::files::Files;
use crate::hash::{HashMap, HashSet};

pub(crate) use settled::Settled;

/// Files inside each other.
const MAX_DEPTH: usize = 40;

/// How many options are looked at to say whether a condition is possible: those that it names, then
/// those that they need.
const MAX_OPTIONS: usize = 60;

/// How many ways to make a condition true are told apart.
const MAX_CASES: usize = 16;

/// An option described more often says nothing here: in U-Boot, 300 boards describe
/// `BOARD_SPECIFIC_OPTIONS` to turn on what they need.
const MAX_ENTRIES: usize = 64;

/// An option that more others turn on can always be on: a condition with all of them would be long.
const MAX_SELECTS: usize = 12;

/// `USB && !PCI`
#[derive(Clone, Debug)]
enum Expr {
    /// `y`, `m` or `n`
    Known(Value),
    Option(Rc<str>),
    Not(Rc<Expr>),
    And(Rc<Expr>, Rc<Expr>),
    Or(Rc<Expr>, Rc<Expr>),
    /// `A = b`, or `A != b`
    Same(Operand, Operand, bool),
    /// `A < 5`
    Compared(Operand, &'static str, Operand),
    /// `m` in a condition: when there can be modules.
    Modules,
    /// Something that only the build knows, such as `$(cc-option,-fpic)`: true or false.
    Asked(Rc<str>),
    /// In one architecture.
    Architecture(Rc<str>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Value {
    No,
    Module,
    Yes,
}

#[derive(Clone, Debug)]
enum Operand {
    Option(Rc<str>),
    Text(Rc<str>),
}

/// How a text is written.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Form {
    #[default]
    Quoted,
    Number,
    Hexadecimal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Bool,
    Tristate,
    /// A text or a number.
    Text,
}

/// One of the places where an option is described.
#[derive(Debug)]
struct Entry {
    place: Place,
    /// Where its file is read: in one architecture, for example. Elsewhere, nothing can turn it on.
    exists: Expr,
    /// `depends on`, with those of the menus around.
    needs: Expr,
    /// When the user can choose its value.
    asked: Option<Expr>,
    /// The first one whose condition is true counts.
    defaults: Vec<(Expr, Operand, Expr)>,
    /// The least and the most that a number can be, and when.
    ranges: Vec<(Operand, Operand, Expr)>,
    choice: Option<usize>,
    /// The same option can have another kind for another architecture.
    kind: Option<(Kind, Form)>,
}

#[derive(Debug, Default)]
struct Described {
    kind: Option<Kind>,
    entries: Vec<Entry>,
    /// The options that this one turns on, with the condition and the number of the entry.
    selects: Vec<(Rc<str>, Expr, usize)>,
    implies: Vec<(Rc<str>, Expr, usize)>,
    /// Those that turn it on, and when.
    selected: Vec<(Rc<str>, Expr)>,
    implied: Vec<(Rc<str>, Expr)>,
}

/// Only one of its options is `y`.
#[derive(Debug, Default)]
struct Choice {
    options: Vec<Rc<str>>,
    /// The one that is on when the user doesn't choose: the first one whose condition is true.
    defaults: Vec<(Rc<str>, Expr)>,
    /// When the user can choose one of them.
    asked: Option<Expr>,
    /// None of them can be on.
    is_optional: bool,
}

/// All the options of a project.
#[derive(Debug, Default)]
pub(crate) struct Kconfig {
    options: HashMap<Rc<str>, Described>,
    choices: Vec<Choice>,
    modules: Option<Rc<str>>,
    /// A file that it reads isn't in the project: there are other options.
    pub has_lost: bool,
    limits: HashMap<UnknownId, Rc<Limits>>,
    cases: HashMap<When, Arc<[Case]>>,
}

/// What is always true of an option. The conditions are kept apart, as only one would be long.
#[derive(Debug, Default)]
struct Limits {
    all: Vec<When>,
    /// Those that only matter when a text has this value: the board of U-Boot has hundreds.
    of_value: HashMap<Rc<str>, When>,
}

impl From<Vec<When>> for Limits {
    fn from(all: Vec<When>) -> Self {
        Self {
            all,
            of_value: HashMap::default(),
        }
    }
}

/// One way to make a condition true.
#[derive(Debug, Default)]
struct Search {
    values: Values,
    /// The option that is `y` in each choice.
    chosen: HashMap<usize, UnknownId>,
}

/// The same once it is found, in the order of the options.
#[derive(Debug)]
pub(crate) struct Case {
    values: Box<[(UnknownId, Allowed)]>,
    chosen: Box<[(usize, UnknownId)]>,
}

impl Case {
    fn new(found: Search) -> Self {
        let mut values: Vec<_> = found.values.into_iter().collect();
        values.sort_by_key(|(id, _)| *id);
        let mut chosen: Vec<_> = found.chosen.into_iter().collect();
        chosen.sort();
        Self {
            values: values.into(),
            chosen: chosen.into(),
        }
    }

    /// Whether no option has two different values.
    fn can_be_with(&self, other: &Self) -> bool {
        are_compatible(&self.values, &other.values, Allowed::can_be)
            && are_compatible(&self.chosen, &other.chosen, |one, other| one == other)
    }
}

/// Whether what is in both lists is compatible. They are in order.
fn are_compatible<K: Ord, V>(
    one: &[(K, V)],
    other: &[(K, V)],
    is_compatible: impl Fn(&V, &V) -> bool,
) -> bool {
    let mut others = other.iter().peekable();
    one.iter().all(|(key, value)| {
        while others.next_if(|(other, _)| other < key).is_some() {}
        match others.peek() {
            Some((other, found)) if other == key => is_compatible(value, found),
            _ => true,
        }
    })
}

/// Whether one of the ways of each condition can be with one of the other.
pub(crate) fn can_be_together(one: &[Case], other: &[Case]) -> bool {
    one.iter()
        .any(|one| other.iter().any(|other| one.can_be_with(other)))
}

/// When something is at least `m`, and when it is `y`.
#[derive(Clone, Copy)]
struct Tri {
    any: When,
    yes: When,
}

/// What an option needs, to be shown.
pub(crate) struct Shown {
    pub kind: Kind,
    pub places: Vec<Place>,
    pub needs: When,
    pub selected: Vec<Rc<str>>,
    pub choice: Vec<Rc<str>>,
}

impl Expr {
    const YES: Self = Self::Known(Value::Yes);

    fn and(self, other: Self) -> Self {
        match (self, other) {
            (Self::Known(Value::Yes), other) | (other, Self::Known(Value::Yes)) => other,
            (one, other) => Self::And(one.into(), other.into()),
        }
    }

    fn not(self) -> Self {
        Self::Not(self.into())
    }

    /// The same as a condition: there, `m` is nothing without modules.
    fn as_condition(&self) -> Self {
        let inside = |expr: &Rc<Self>| Rc::new(expr.as_condition());
        match self {
            Self::Known(Value::Module) => Self::Modules,
            Self::Not(one) => Self::Not(inside(one)),
            Self::And(one, other) => Self::And(inside(one), inside(other)),
            Self::Or(one, other) => Self::Or(inside(one), inside(other)),
            other => other.clone(),
        }
    }

    /// `y`, `m` and `n` are the same with quotes.
    fn of(word: &str, is_quoted: bool) -> Self {
        match word {
            "y" => Self::Known(Value::Yes),
            "m" => Self::Known(Value::Module),
            "n" => Self::Known(Value::No),
            _ if word.contains('$') => Self::Asked(word.into()),
            _ if is_quoted => Self::Known(Value::No),
            _ => Self::Option(word.into()),
        }
    }
}

/// A part of a line.
#[derive(Clone, Debug, PartialEq)]
enum Token {
    Word(Rc<str>),
    Quoted(Rc<str>),
    /// `&&`, `=`, `(`...
    Sign(&'static str),
}

const SIGNS: [&str; 11] = ["&&", "||", "!=", "<=", ">=", "=", "<", ">", "!", "(", ")"];

fn tokens(line: &str) -> Vec<Token> {
    let mut found = Vec::new();
    let mut rest = line.trim_start();
    while let Some(first) = rest.chars().next() {
        if first == '#' {
            break;
        }
        if first == '"' || first == '\'' {
            let mut text = String::new();
            let mut letters = rest[1..].char_indices();
            let mut end = rest.len();
            while let Some((at, letter)) = letters.next() {
                match letter {
                    '\\' => text.extend(letters.next().map(|(_, letter)| letter)),
                    _ if letter == first => {
                        end = at + 2;
                        break;
                    }
                    _ => text.push(letter),
                }
            }
            found.push(Token::Quoted(text.into()));
            rest = rest[end..].trim_start();
            continue;
        }
        if let Some(sign) = SIGNS.iter().find(|sign| rest.starts_with(**sign)) {
            found.push(Token::Sign(sign));
            rest = rest[sign.len()..].trim_start();
            continue;
        }
        // `$(cc-option,-fpic -a (b))` is only one word.
        let mut depth = 0;
        let mut end = rest.len();
        for (at, letter) in rest.char_indices() {
            match letter {
                '(' if depth > 0 || rest[..at].ends_with('$') => depth += 1,
                ')' if depth > 0 => depth -= 1,
                _ if depth > 0 => {}
                _ if letter.is_whitespace() || "\"'#!=<>&|()".contains(letter) => {
                    end = at;
                    break;
                }
                _ => {}
            }
        }
        // A letter that means nothing alone, such as `&`.
        let end = end.max(first.len_utf8());
        found.push(Token::Word(rest[..end].into()));
        rest = rest[end..].trim_start();
    }
    found
}

/// Reads an expression, from the first token that is left.
struct Reader<'t> {
    left: &'t [Token],
}

impl Reader<'_> {
    fn sign(&mut self, wanted: &[&'static str]) -> Option<&'static str> {
        let Some(Token::Sign(sign)) = self.left.first() else {
            return None;
        };
        let found = wanted.iter().find(|other| *other == sign)?;
        self.left = &self.left[1..];
        Some(found)
    }

    fn any(&mut self) -> Option<Expr> {
        let mut found = self.all()?;
        while self.sign(&["||"]).is_some() {
            found = Expr::Or(found.into(), self.all()?.into());
        }
        Some(found)
    }

    fn all(&mut self) -> Option<Expr> {
        let mut found = self.one()?;
        while self.sign(&["&&"]).is_some() {
            found = Expr::And(found.into(), self.one()?.into());
        }
        Some(found)
    }

    fn one(&mut self) -> Option<Expr> {
        if self.sign(&["!"]).is_some() {
            return Some(self.one()?.not());
        }
        if self.sign(&["("]).is_some() {
            let inside = self.any()?;
            self.sign(&[")"])?;
            return Some(inside);
        }
        let first = self.word()?;
        let Some(sign) = self.sign(&["=", "!=", "<", ">", "<=", ">="]) else {
            return Some(match &first {
                Token::Quoted(text) => Expr::of(text, true),
                Token::Word(text) => Expr::of(text, false),
                Token::Sign(_) => return None,
            });
        };
        let (one, other) = (Operand::of(&first)?, Operand::of(&self.word()?)?);
        Some(match sign {
            "=" => Expr::Same(one, other, true),
            "!=" => Expr::Same(one, other, false),
            _ => Expr::Compared(one, sign, other),
        })
    }

    fn word(&mut self) -> Option<Token> {
        let (first, rest) = self.left.split_first()?;
        self.left = rest;
        (!matches!(first, Token::Sign(_))).then(|| first.clone())
    }
}

impl Operand {
    fn of(token: &Token) -> Option<Self> {
        match token {
            Token::Quoted(text) => Some(Self::Text(text.clone())),
            Token::Word(text) if matches!(&**text, "y" | "m" | "n") || text.contains('$') => {
                Some(Self::Text(text.clone()))
            }
            Token::Word(text) => Some(Self::Option(text.clone())),
            Token::Sign(_) => None,
        }
    }

    fn text(&self) -> &str {
        match self {
            Self::Option(text) | Self::Text(text) => text,
        }
    }
}

/// What is open around a line.
enum Block {
    /// A file that is only read in some configurations.
    File(Expr),
    If(Expr),
    Menu {
        needs: Expr,
        visible: Expr,
    },
    Choice {
        needs: Expr,
        number: usize,
    },
}

/// What the lines that follow describe.
#[derive(Clone)]
enum Current {
    Nothing,
    Option(Rc<str>),
    /// The last block that is open.
    Block,
}

struct Parser<'p> {
    files: &'p Files<'p>,
    top: &'p str,
    found: Kconfig,
    blocks: Vec<Block>,
    current: Current,
    depth: usize,
}

/// Reads the options, from the file `Kconfig` of the top folder. `None` when there is none.
pub(crate) fn read(files: &Files, top: &str) -> Option<Kconfig> {
    let first = format!("{top}Kconfig");
    files.text(&first)?;
    let mut parser = Parser {
        files,
        top,
        found: Kconfig::default(),
        blocks: Vec::new(),
        current: Current::Nothing,
        depth: 0,
    };
    parser.file(&first);
    let mut found = parser.found;
    for option in found.options.values_mut() {
        let is_in_choice = option.entries.iter().any(|entry| entry.choice.is_some());
        if option.kind.is_none() && is_in_choice {
            option.kind = Some(Kind::Bool);
        }
    }
    // From the other side: what turns each option on.
    let mut turned_on = Vec::new();
    for (name, option) in &found.options {
        let selects = option.selects.iter().map(|one| (one, true));
        for ((target, when, entry), is_select) in
            selects.chain(option.implies.iter().map(|one| (one, false)))
        {
            // Its own needs count: `select` does nothing without them.
            let needs = option.entries[*entry].needs.clone();
            let when = Expr::Option(name.clone()).and(when.clone()).and(needs);
            turned_on.push((target.clone(), name.clone(), when, is_select));
        }
    }
    turned_on.sort_by(|one, other| (&one.0, &one.1).cmp(&(&other.0, &other.1)));
    for (target, name, when, is_select) in turned_on {
        if let Some(option) = found.options.get_mut(&target) {
            let list = match is_select {
                true => &mut option.selected,
                false => &mut option.implied,
            };
            list.push((name, when));
        }
    }
    Some(found)
}

impl Parser<'_> {
    fn file(&mut self, path: &str) {
        let Some(text) = self.files.text(path) else {
            return;
        };
        if self.depth > MAX_DEPTH {
            return;
        }
        self.depth += 1;
        self.current = Current::Nothing;
        let blocks = self.blocks.len();
        let mut lines = text.lines().enumerate().peekable();
        while let Some((number, line)) = lines.next() {
            let mut whole = line.to_owned();
            while whole.ends_with('\\') {
                whole.pop();
                whole.push(' ');
                whole += lines.next().map_or("", |(_, line)| line);
            }
            let word = whole.split_whitespace().next().unwrap_or_default();
            if matches!(word, "help" | "---help---") && !matches!(self.current, Current::Nothing) {
                // The text ends where a line is less indented than its first one.
                let mut first = None;
                while let Some((_, line)) = lines.peek() {
                    if !line.trim().is_empty() {
                        let own = indentation(line);
                        if own == 0 || own < *first.get_or_insert(own) {
                            break;
                        }
                    }
                    lines.next();
                }
                continue;
            }
            self.line(path, number + 1, &whole);
        }
        // A block is always closed in its file.
        self.blocks.truncate(blocks);
        self.current = Current::Nothing;
        self.depth -= 1;
    }

    fn line(&mut self, path: &str, number: usize, line: &str) {
        let tokens = tokens(line);
        let Some((Token::Word(first), rest)) = tokens.split_first() else {
            return;
        };
        match &**first {
            "config" | "menuconfig" => {
                let Some(Token::Word(name)) = rest.first() else {
                    return;
                };
                let place = Place {
                    file: path.into(),
                    line: number,
                };
                self.option(name.clone(), place);
            }
            "if" => {
                let needs = self.expr(rest).as_condition();
                self.blocks.push(Block::If(needs));
                self.current = Current::Nothing;
            }
            "menu" => {
                self.blocks.push(Block::Menu {
                    needs: Expr::YES,
                    visible: Expr::YES,
                });
                self.current = Current::Block;
            }
            "choice" => {
                self.blocks.push(Block::Choice {
                    needs: Expr::YES,
                    number: self.found.choices.len(),
                });
                self.found.choices.push(Choice::default());
                self.current = Current::Block;
            }
            "endif" | "endmenu" | "endchoice" => {
                self.blocks.pop();
                self.current = Current::Nothing;
            }
            "source" | "osource" | "rsource" | "orsource" => {
                let Some(Token::Quoted(name) | Token::Word(name)) = rest.first() else {
                    return;
                };
                let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
                let name = match first.contains("rsource") {
                    true if !folder.is_empty() => simple(&format!("{folder}/{name}")),
                    true => simple(name),
                    false => format!("{}{name}", self.top),
                };
                let is_optional = first.starts_with('o');
                self.found.has_lost |= !self.source(&name) && !is_optional;
            }
            "comment" | "mainmenu" => self.current = Current::Nothing,
            _ => self.property(first, rest),
        }
    }

    /// `source "arch/$(SRCARCH)/Kconfig"`. `false` when there is no such file.
    fn source(&mut self, name: &str) -> bool {
        let name = name.replace("$(srctree)/", "").replace("$srctree/", "");
        if let Some((before, after)) = name.split_once("$(SRCARCH)")
            && !after.contains('$')
        {
            let files = self.files;
            let paths = files.matching(&format!("{before}*{after}"));
            let is_there = !paths.is_empty();
            for path in paths {
                let inside = path.strip_prefix(before);
                let architecture = inside.and_then(|rest| rest.strip_suffix(after));
                let architecture = architecture.unwrap_or_default().to_owned();
                let block = Block::File(Expr::Architecture(architecture.into()));
                self.blocks.push(block);
                self.file(path);
                self.blocks.pop();
            }
            return is_there;
        }
        if !name.contains(['$', '*', '?']) {
            self.file(&name);
            return self.files.has(&name);
        }
        // `arch/$(HEADER_ARCH)/um/Kconfig`: any of them.
        let mut pattern = String::new();
        let mut rest = &*name;
        while let Some((before, after)) = rest.split_once("$(") {
            pattern += before;
            pattern.push('*');
            rest = after.split_once(')').map_or("", |(_, rest)| rest);
        }
        pattern += rest;
        let is_unknown = name.contains('$');
        let paths = self.files.matching(&pattern);
        // `source "drivers/*/Kconfig"` can read nothing.
        let is_there = !is_unknown || !paths.is_empty();
        for path in paths {
            let reason = match is_unknown {
                true => Expr::Asked(format!("{name} is {path}").into()),
                false => Expr::YES,
            };
            self.blocks.push(Block::File(reason));
            self.file(path);
            self.blocks.pop();
        }
        is_there
    }

    fn option(&mut self, name: Rc<str>, place: Place) {
        let mut needs = Expr::YES;
        let mut exists = Expr::YES;
        let mut choice = None;
        for block in &self.blocks {
            let inside = match block {
                Block::File(when) => {
                    exists = exists.and(when.clone());
                    when
                }
                Block::If(needs) | Block::Menu { needs, .. } => needs,
                Block::Choice { needs, number, .. } => {
                    choice = Some(*number);
                    needs
                }
            };
            needs = needs.and(inside.clone());
        }
        if let Some(number) = choice {
            let list = &mut self.found.choices[number].options;
            if !list.contains(&name) {
                list.push(name.clone());
            }
        }
        let option = self.found.options.entry(name.clone()).or_default();
        option.entries.push(Entry {
            place,
            exists,
            needs,
            asked: None,
            defaults: Vec::new(),
            ranges: Vec::new(),
            choice,
            kind: None,
        });
        self.current = Current::Option(name);
    }

    fn expr(&self, tokens: &[Token]) -> Expr {
        let mut reader = Reader { left: tokens };
        // What is not understood is not known.
        let unknown = || Expr::Asked(format!("{tokens:?}").into());
        reader.any().unwrap_or_else(unknown)
    }

    /// The part before `if`, and the condition after it.
    fn with_if<'t>(&self, tokens: &'t [Token]) -> (&'t [Token], Expr) {
        let is_if = |token: &Token| matches!(token, Token::Word(word) if **word == *"if");
        match tokens.iter().position(is_if) {
            Some(at) => (&tokens[..at], self.expr(&tokens[at + 1..]).as_condition()),
            None => (tokens, Expr::YES),
        }
    }

    fn property(&mut self, name: &str, rest: &[Token]) {
        let (value, when) = self.with_if(rest);
        match self.current.clone() {
            Current::Nothing => {}
            Current::Block => self.block_property(name, value, when),
            Current::Option(option) => self.option_property(&option, name, value, when),
        }
    }

    /// `depends on A`, or `depends on A if B`
    fn needs(&self, value: &[Token], when: &Expr) -> Expr {
        let inside = match value.split_first() {
            Some((Token::Word(on), rest)) if **on == *"on" => self.expr(rest).as_condition(),
            _ => Expr::YES,
        };
        match when {
            Expr::Known(Value::Yes) => inside,
            when => Expr::Or(when.clone().not().into(), inside.into()),
        }
    }

    /// The menus around say when a question is asked. When the one of a choice isn't, its default is
    /// still chosen.
    fn visible(&self) -> Expr {
        let mut visible = Expr::YES;
        for block in &self.blocks {
            if let Block::Menu {
                visible: inside, ..
            } = block
            {
                visible = visible.and(inside.clone());
            }
        }
        visible
    }

    fn block_property(&mut self, name: &str, value: &[Token], when: Expr) {
        let inside = self.needs(value, &when);
        let around = self.visible();
        match (self.blocks.last_mut(), name) {
            (Some(Block::Menu { needs, .. } | Block::Choice { needs, .. }), "depends") => {
                *needs = needs.clone().and(inside);
            }
            (Some(Block::Menu { visible, .. }), "visible") => {
                *visible = visible.clone().and(when);
            }
            (Some(Block::Choice { number, .. }), "default") => {
                if let Some(Token::Word(name) | Token::Quoted(name)) = value.first() {
                    let choice = &mut self.found.choices[*number];
                    choice.defaults.push((name.clone(), when));
                }
            }
            (Some(Block::Choice { number, .. }), "optional") => {
                self.found.choices[*number].is_optional = true;
            }
            (Some(Block::Choice { number, .. }), "prompt" | "bool" | "boolean" | "tristate")
                if !value.is_empty() =>
            {
                self.found.choices[*number].asked = Some(around.and(when));
            }
            _ => {}
        }
    }

    fn option_property(&mut self, option: &Rc<str>, name: &str, value: &[Token], when: Expr) {
        let visible = self.visible();
        let inside = self.needs(value, &when);
        let given = (!value.is_empty()).then(|| self.expr(value));
        let first = value.first().and_then(Operand::of);
        let described = self.found.options.entry(option.clone()).or_default();
        let number = described.entries.len().saturating_sub(1);
        let Some(entry) = described.entries.last_mut() else {
            return;
        };
        let kind = match name {
            "bool" | "def_bool" | "boolean" => Some(Kind::Bool),
            "tristate" | "def_tristate" => Some(Kind::Tristate),
            "string" | "int" | "hex" => Some(Kind::Text),
            _ => None,
        };
        if let Some(kind) = kind {
            described.kind = Some(kind);
            let form = match name {
                "int" => Form::Number,
                "hex" => Form::Hexadecimal,
                _ => Form::Quoted,
            };
            entry.kind = Some((kind, form));
        }
        match name {
            "depends" => entry.needs = entry.needs.clone().and(inside),
            "bool" | "boolean" | "tristate" | "string" | "int" | "hex" | "prompt"
                if given.is_some() =>
            {
                entry.asked = Some(visible.and(when));
            }
            "default" | "def_bool" | "def_tristate" => {
                if let Some(given) = given {
                    // `!A` isn't the value of a text.
                    let first = first.unwrap_or_else(|| Operand::Text("$".into()));
                    entry.defaults.push((given, first, when));
                }
            }
            "select" | "imply" => {
                if let Some(Token::Word(target)) = value.first() {
                    let list = match name {
                        "select" => &mut described.selects,
                        _ => &mut described.implies,
                    };
                    list.push((target.clone(), when, number));
                }
            }
            "range" => {
                if let [low, high] = value
                    && let (Some(low), Some(high)) = (Operand::of(low), Operand::of(high))
                {
                    entry.ranges.push((low, high, when));
                }
            }
            "modules" => self.found.modules = Some(option.clone()),
            "option" if matches!(value.first(), Some(Token::Word(word)) if **word == *"modules") => {
                self.found.modules = Some(option.clone());
            }
            // `option env="HOME"`: only the build knows it.
            "option" => {
                if let [Token::Word(word), Token::Sign("="), Token::Quoted(name)] = value
                    && **word == *"env"
                {
                    let value = Operand::Text(format!("$({name})").into());
                    let asked = Expr::Asked(value.text().into());
                    entry.defaults.push((asked, value, when));
                }
            }
            // It only gives its old value to another option.
            "transitional" => entry.asked = Some(Expr::YES),
            _ => {}
        }
    }
}

/// `a/../b/./c` is `b/c`.
pub(crate) fn simple(path: &str) -> String {
    let mut names: Vec<&str> = Vec::new();
    for name in path.split('/') {
        match name {
            "" | "." => {}
            ".." if names.last().is_some_and(|last| *last != "..") => drop(names.pop()),
            name => names.push(name),
        }
    }
    names.join("/")
}

fn indentation(line: &str) -> usize {
    let mut width = 0;
    for letter in line.chars() {
        match letter {
            ' ' => width += 1,
            '\t' => width = (width / 8 + 1) * 8,
            _ => break,
        }
    }
    width
}

impl Tri {
    const NEVER: Self = Self {
        any: When::NEVER,
        yes: When::NEVER,
    };
    const ALWAYS: Self = Self {
        any: When::ALWAYS,
        yes: When::ALWAYS,
    };

    fn is(when: When) -> Self {
        Self {
            any: when,
            yes: when,
        }
    }

    fn and(self, conditions: &mut Conditions, other: Self) -> Self {
        Self {
            any: conditions.and(self.any, other.any),
            yes: conditions.and(self.yes, other.yes),
        }
    }

    fn or(self, conditions: &mut Conditions, other: Self) -> Self {
        Self {
            any: conditions.or(self.any, other.any),
            yes: conditions.or(self.yes, other.yes),
        }
    }
}

impl Kconfig {
    fn id(conditions: &mut Conditions, name: &str) -> UnknownId {
        conditions.unknown(Unknown::Option(format!("CONFIG_{name}").into()))
    }

    fn value(&self, conditions: &mut Conditions, expr: &Expr) -> Tri {
        match expr {
            Expr::Known(Value::Yes) => Tri::ALWAYS,
            Expr::Known(Value::Module) => Tri {
                any: When::ALWAYS,
                yes: When::NEVER,
            },
            Expr::Known(Value::No) => Tri::NEVER,
            Expr::Modules => Tri {
                any: self.has_modules(conditions),
                yes: When::NEVER,
            },
            Expr::Option(name) => {
                let kind = self.options.get(name).and_then(|option| option.kind);
                let id = Self::id(conditions, name);
                match kind {
                    // An option that is not there is `n`, and a text too.
                    None | Some(Kind::Text) => Tri::NEVER,
                    Some(kind) => {
                        let yes = conditions.is(id, "y");
                        let mut any = yes;
                        if kind == Kind::Tristate {
                            let module = conditions.is(id, "m");
                            any = conditions.or(yes, module);
                        }
                        Tri { any, yes }
                    }
                }
            }
            Expr::Not(inside) => {
                let inside = self.value(conditions, inside);
                Tri {
                    any: conditions.not(inside.yes),
                    yes: conditions.not(inside.any),
                }
            }
            Expr::And(one, other) => {
                let one = self.value(conditions, one);
                let other = self.value(conditions, other);
                one.and(conditions, other)
            }
            Expr::Or(one, other) => {
                let one = self.value(conditions, one);
                let other = self.value(conditions, other);
                one.or(conditions, other)
            }
            Expr::Same(one, other, is_same) => {
                let same = self.are_same(conditions, one, other);
                Tri::is(if *is_same { same } else { conditions.not(same) })
            }
            // Only one configuration can say it.
            Expr::Compared(one, sign, other) => {
                let text = format!("{} {sign} {}", one.text(), other.text());
                Tri::is(conditions.test(Test::Other(text.into())))
            }
            Expr::Asked(text) => Tri::is(conditions.test(Test::Other((**text).into()))),
            Expr::Architecture(name) => {
                let option = conditions.unknown(Unknown::Option("SRCARCH".into()));
                Tri::is(conditions.is(option, name))
            }
        }
    }

    fn has_modules(&self, conditions: &mut Conditions) -> When {
        let Some(name) = &self.modules else {
            return When::NEVER;
        };
        let modules = Self::id(conditions, name);
        conditions.is(modules, "y")
    }

    /// `A = b`
    fn are_same(&self, conditions: &mut Conditions, one: &Operand, other: &Operand) -> When {
        let kind = |operand: &Operand| match operand {
            Operand::Option(name) => self.options.get(name).and_then(|option| option.kind),
            Operand::Text(_) => None,
        };
        match (kind(one), kind(other)) {
            // A word that is not an option is a text.
            (None, None) if !one.text().contains('$') && !other.text().contains('$') => {
                match one.text() == other.text() {
                    true => When::ALWAYS,
                    false => When::NEVER,
                }
            }
            (Some(kind), None) if !other.text().contains('$') => {
                self.is(conditions, one.text(), kind, other.text())
            }
            (None, Some(kind)) if !one.text().contains('$') => {
                self.is(conditions, other.text(), kind, one.text())
            }
            (Some(_), Some(_))
                if kind(one) != Some(Kind::Text) && kind(other) != Some(Kind::Text) =>
            {
                let mut same = When::NEVER;
                for value in ["y", "m", "n"] {
                    let one = self.is(conditions, one.text(), Kind::Tristate, value);
                    let other = self.is(conditions, other.text(), Kind::Tristate, value);
                    let both = conditions.and(one, other);
                    same = conditions.or(same, both);
                }
                same
            }
            _ => {
                let text = format!("{} = {}", one.text(), other.text());
                conditions.test(Test::Other(text.into()))
            }
        }
    }

    fn is(&self, conditions: &mut Conditions, name: &str, kind: Kind, value: &str) -> When {
        let id = Self::id(conditions, name);
        match value {
            "n" if kind != Kind::Text => conditions.is_empty(id),
            _ => conditions.is(id, value),
        }
    }

    /// What the options say of the value of one of them, whatever the user chooses.
    fn limit(&mut self, conditions: &mut Conditions, id: UnknownId) -> Rc<Limits> {
        if let Some(known) = self.limits.get(&id) {
            return known.clone();
        }
        let mut limit = self.find_limit(conditions, id);
        limit.all.retain(|when| *when != When::ALWAYS);
        let limit = Rc::new(limit);
        self.limits.insert(id, limit.clone());
        limit
    }

    fn find_limit(&self, conditions: &mut Conditions, id: UnknownId) -> Limits {
        let Unknown::Option(name) = conditions.get(id).clone() else {
            return Limits::default();
        };
        let Some(name) = name.strip_prefix("CONFIG_") else {
            return Limits::default();
        };
        let Some(option) = self.options.get(name) else {
            // Nobody can give it.
            return Limits::from(vec![conditions.is_empty(id)]);
        };
        match option.kind {
            Some(Kind::Text) => self.text_limit(conditions, id, option),
            Some(_) if option.entries.len() > MAX_ENTRIES => Limits::default(),
            Some(kind) => self.switch_limit(conditions, id, option, kind).into(),
            None => Limits::default(),
        }
    }

    /// When the user can choose the value, and when the option can be there.
    fn asked(&self, conditions: &mut Conditions, option: &Described) -> (Tri, Tri) {
        let (mut asked, mut needs) = (Tri::NEVER, Tri::NEVER);
        for entry in &option.entries {
            let inside = self.value(conditions, &entry.needs);
            needs = needs.or(conditions, inside);
            if let Some(visible) = &entry.asked {
                let visible = self.value(conditions, visible).and(conditions, inside);
                asked = asked.or(conditions, visible);
            }
        }
        (asked, needs)
    }

    fn switch_limit(
        &self,
        conditions: &mut Conditions,
        id: UnknownId,
        option: &Described,
        kind: Kind,
    ) -> Vec<When> {
        let (asked, needs) = self.asked(conditions, option);
        let mut usual = Tri::NEVER;
        let mut left = When::ALWAYS;
        for entry in &option.entries {
            let inside = self.value(conditions, &entry.needs);
            for (value, _, when) in &entry.defaults {
                let when = self.value(conditions, when).and(conditions, inside);
                let here = Tri {
                    any: conditions.and(left, when.any),
                    yes: conditions.and(left, when.yes),
                };
                let value = self.value(conditions, value).and(conditions, here);
                usual = usual.or(conditions, value);
                left = conditions.without(left, when.any);
            }
        }
        // Each option that turns it on, alone.
        let mut turned_on = Vec::new();
        for (_, when) in &option.selected {
            turned_on.push(self.value(conditions, when));
        }
        let has_many = option.selected.len() + option.implied.len() > MAX_SELECTS;
        let mut selected = Tri::NEVER;
        let mut implied = Tri::NEVER;
        if !has_many {
            for when in &turned_on {
                selected = selected.or(conditions, *when);
            }
            for (_, when) in &option.implied {
                let when = self.value(conditions, when);
                implied = implied.or(conditions, when);
            }
            implied = implied.and(conditions, needs);
        }
        let mut exists = When::NEVER;
        for entry in &option.entries {
            let here = self.value(conditions, &entry.exists);
            exists = conditions.or(exists, here.any);
        }
        let yes = conditions.is(id, "y");
        let module = conditions.is(id, "m");
        let empty = conditions.is_empty(id);
        let there = conditions.or(yes, module);
        // Without modules, `m` becomes `y`.
        let modules = self.has_modules(conditions);
        let is_choice = option.entries.iter().any(|entry| entry.choice.is_some());
        let mut limit = vec![if kind == Kind::Bool {
            conditions.or(yes, empty)
        } else {
            conditions.or(there, empty)
        }];
        limit.push(implies(conditions, there, exists));
        if kind == Kind::Tristate {
            limit.push(implies(conditions, module, modules));
        }
        // `m` is enough for `y` when there is no `m`.
        let becomes_yes = |conditions: &mut Conditions, value: Tri| {
            let without = match kind {
                Kind::Bool => value.any,
                _ => conditions.without(value.any, modules),
            };
            conditions.or(value.yes, without)
        };
        if !has_many {
            let mut most = asked.or(conditions, usual);
            most = most.or(conditions, implied);
            // `select` does nothing to an option of a choice.
            most = most.or(conditions, selected);
            limit.push(implies(conditions, there, most.any));
            let most = becomes_yes(conditions, most);
            limit.push(implies(conditions, yes, most));
        }
        if is_choice {
            return limit;
        }
        // What it is at least: what turns it on, and its usual value when nobody can choose.
        let alone = conditions.not(asked.any);
        let usual = Tri {
            any: conditions.and(usual.any, alone),
            yes: conditions.and(usual.yes, alone),
        };
        // Where nothing describes it, nothing turns it on.
        let on: Vec<_> = turned_on
            .iter()
            .map(|when| when.and(conditions, Tri::is(exists)))
            .collect();
        for least in on.into_iter().chain([usual]) {
            limit.push(implies(conditions, least.any, there));
            let least = becomes_yes(conditions, least);
            limit.push(implies(conditions, least, yes));
        }
        limit
    }

    /// `default "arm" if ARM`: it is only `arm` there, or where the user chooses the text. The board of
    /// U-Boot is described hundreds of times: one condition for each value stays short.
    fn text_limit(&self, conditions: &mut Conditions, id: UnknownId, option: &Described) -> Limits {
        let mut any = When::NEVER;
        let mut values: BTreeMap<Rc<str>, When> = BTreeMap::new();
        for entry in &option.entries {
            if entry.asked.is_none() && entry.defaults.is_empty() {
                continue;
            }
            let inside = self.value(conditions, &entry.needs);
            if let Some(visible) = &entry.asked {
                let visible = self.value(conditions, visible).and(conditions, inside);
                any = conditions.or(any, visible.any);
            }
            for (_, value, when) in &entry.defaults {
                let when = self.value(conditions, when).and(conditions, inside).any;
                let known = match value {
                    Operand::Text(text) if !text.contains('$') => {
                        values.entry(text.clone()).or_insert(When::NEVER)
                    }
                    // The value of another option.
                    _ => &mut any,
                };
                *known = conditions.or(*known, when);
            }
        }
        if any == When::ALWAYS {
            return Limits::default();
        }
        let mut limits = Limits::default();
        for (text, when) in values.iter().filter(|(text, _)| !text.is_empty()) {
            let same = conditions.is(id, text);
            let when = conditions.or(*when, any);
            let when = implies(conditions, same, when);
            limits.of_value.insert(text.clone(), when);
        }
        limits
    }

    /// Whether a condition can be true with what the options allow.
    pub fn is_possible(&mut self, conditions: &mut Conditions, when: When) -> bool {
        !self.cases(conditions, when).is_empty()
    }

    /// The ways to make a condition true, with the values that each one gives to the options. None when it
    /// is impossible. Some of those given can be: only what is sure is left out.
    pub fn cases(&mut self, conditions: &mut Conditions, when: When) -> Arc<[Case]> {
        if let Some(known) = self.cases.get(&when) {
            return known.clone();
        }
        let mut found = Vec::new();
        let mut left = VecDeque::from([Values::default()]);
        while let Some(values) = left.pop_front() {
            let mut case = Search {
                values,
                ..Search::default()
            };
            if !self.follow(conditions, when, &mut case) {
                continue;
            }
            // With what the options add, it can be false now.
            if conditions.narrow(when, &case.values).is_none() {
                continue;
            }
            let split = conditions.split(when, &case.values);
            let count = found.len() + left.len();
            match split.filter(|(_, ways)| count + ways.len() <= MAX_CASES) {
                Some((id, ways)) => left.extend(ways.into_iter().map(|way| {
                    let mut values = case.values.clone();
                    let way = values
                        .get(&id)
                        .map_or(way.clone(), |before| before.and(&way));
                    values.insert(id, way);
                    values
                })),
                None => found.push(Case::new(case)),
            }
        }
        let found: Arc<[Case]> = found.into();
        self.cases.insert(when, found.clone());
        found
    }

    /// Adds what the options say once some values are known: `PCI = y` for what depends on it. `false` when
    /// it can't be.
    fn follow(&mut self, conditions: &mut Conditions, when: When, case: &mut Search) -> bool {
        let Search {
            values: known,
            chosen,
        } = case;
        // Those that the search chose itself.
        for (&id, allowed) in known.iter() {
            if conditions.text_of(allowed) == Some("y")
                && let Some(choice) = self.choice(conditions, id)
                && *chosen.entry(choice).or_insert(id) != id
            {
                return false;
            }
        }
        let mut left: VecDeque<UnknownId> = known.keys().copied().collect();
        let mut waiting: BTreeSet<UnknownId> = left.iter().copied().collect();
        let mut seen: BTreeSet<UnknownId> = BTreeSet::new();
        let mut limits = Rc::new(Limits::from(vec![when]));
        let mut of_value = None;
        loop {
            for &limit in limits.all.iter().chain(&of_value) {
                let Some(found) = conditions.narrow(limit, known) else {
                    return false;
                };
                for (id, allowed) in found {
                    let allowed = known
                        .get(&id)
                        .map_or(allowed.clone(), |before| before.and(&allowed));
                    if allowed.is_none() {
                        return false;
                    }
                    if known.get(&id) == Some(&allowed) {
                        continue;
                    }
                    if conditions.text_of(&allowed) == Some("y")
                        && let Some(choice) = self.choice(conditions, id)
                        && *chosen.entry(choice).or_insert(id) != id
                    {
                        return false;
                    }
                    known.insert(id, allowed);
                    if waiting.insert(id) {
                        left.push_back(id);
                    }
                }
            }
            let Some(id) = left.pop_front() else {
                return true;
            };
            waiting.remove(&id);
            seen.insert(id);
            if seen.len() > MAX_OPTIONS {
                return true;
            }
            limits = self.limit(conditions, id);
            let text = known.get(&id).and_then(|value| conditions.text_of(value));
            of_value = text.and_then(|text| limits.of_value.get(text).copied());
        }
    }

    /// The choice of an option. Described twice, it can be in one for some architectures only.
    fn choice(&self, conditions: &Conditions, id: UnknownId) -> Option<usize> {
        let Unknown::Option(name) = conditions.get(id) else {
            return None;
        };
        let option = self.options.get(name.strip_prefix("CONFIG_")?)?;
        let mut choices = option.entries.iter().map(|entry| entry.choice);
        let first = choices.next()?;
        choices.all(|one| one == first).then_some(first)?
    }

    /// The options that are `y` or nothing: `CONFIG_PCI`.
    pub fn switches(&self) -> HashSet<Box<str>> {
        let has_modules = self.modules.is_some();
        let is_switch = |option: &Described| match option.kind {
            Some(Kind::Bool) => true,
            Some(Kind::Tristate) => !has_modules,
            _ => false,
        };
        let options = self.options.iter().filter(|(_, option)| is_switch(option));
        let names = options.map(|(name, _)| format!("CONFIG_{name}").into());
        names.collect()
    }

    /// The limit of an option, from its whole name.
    pub fn limit_of(&mut self, conditions: &mut Conditions, name: &str) -> Option<Vec<When>> {
        self.options.get(name.strip_prefix("CONFIG_")?)?;
        let id = conditions.unknown(Unknown::Option(name.into()));
        let limits = self.limit(conditions, id);
        let all = limits.all.iter().chain(limits.of_value.values());
        Some(all.copied().collect())
    }

    /// The names of all the options, in alphabetical order.
    pub fn names(&self) -> Vec<Rc<str>> {
        let mut names: Vec<_> = self.options.keys().cloned().collect();
        names.sort();
        names
    }

    pub fn show(&self, conditions: &mut Conditions, name: &str) -> Option<Shown> {
        let option = self.options.get(name)?;
        let (_, needs) = self.asked(conditions, option);
        let choices = option.entries.iter().filter_map(|entry| entry.choice);
        let choice = choices.flat_map(|number| &self.choices[number].options);
        let mut selected: Vec<_> = option
            .selected
            .iter()
            .map(|(name, _)| name.clone())
            .collect();
        selected.dedup();
        Some(Shown {
            kind: option.kind.unwrap_or(Kind::Text),
            places: option
                .entries
                .iter()
                .map(|entry| entry.place.clone())
                .collect(),
            needs: needs.any,
            selected,
            choice: choice.filter(|other| ***other != *name).cloned().collect(),
        })
    }
}

/// `one` is never true without `other`.
fn implies(conditions: &mut Conditions, one: When, other: When) -> When {
    let not = conditions.not(one);
    conditions.or(not, other)
}
