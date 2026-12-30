//! Cuts a `meson.build` into its statements.

use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Operator {
    Add,
    Subtract,
    Multiply,
    /// Also joins two paths.
    Divide,
    Rest,
    Same,
    Other,
    Less,
    LessOrSame,
    More,
    MoreOrSame,
    In,
    NotIn,
    And,
    Or,
}

#[derive(Debug)]
pub(super) enum Expression {
    /// In `f'a @NAME@'`, the names are replaced.
    Text {
        text: Rc<str>,
        is_format: bool,
    },
    Number(i64),
    Bool(bool),
    Name(Rc<str>),
    List(Vec<Node>),
    Dictionary(Vec<(Node, Node)>),
    Not(Box<Node>),
    Minus(Box<Node>),
    Both(Operator, Box<Node>, Box<Node>),
    /// `a ? b : c`
    Choice(Box<Node>, Box<Node>, Box<Node>),
    Index(Box<Node>, Box<Node>),
    Method(Box<Node>, Rc<str>, Arguments),
    Call(Rc<str>, Arguments),
}

#[derive(Debug)]
pub(super) struct Node {
    pub expression: Expression,
}

#[derive(Debug, Default)]
pub(super) struct Arguments {
    pub values: Vec<Node>,
    /// `sources: files`
    pub named: Vec<(Rc<str>, Node)>,
}

impl Arguments {
    pub fn named(&self, name: &str) -> Option<&Node> {
        let mut named = self.named.iter();
        named
            .find(|(other, _)| **other == *name)
            .map(|(_, node)| node)
    }
}

pub(super) type Block = Rc<[Statement]>;

#[derive(Debug)]
pub(super) struct Statement {
    pub line: usize,
    pub kind: StatementKind,
}

#[derive(Debug)]
pub(super) enum StatementKind {
    Assign(Rc<str>, Node),
    /// `+=`
    Append(Rc<str>, Node),
    Expression(Node),
    /// Each test with its side. The last one can have no test.
    If(Vec<(Option<Node>, Block)>),
    ForEach(Vec<Rc<str>>, Node, Block),
    Break,
    Continue,
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Text(Rc<str>, bool),
    Number(i64),
    Name(Rc<str>),
    Symbol(&'static str),
    NewLine,
}

/// The longest ones first.
const SYMBOLS: [&str; 24] = [
    "+=", "==", "!=", "<=", ">=", "(", ")", "[", "]", "{", "}", ",", ":", "?", ".", "=", "<", ">",
    "+", "-", "*", "/", "%", ";",
];

/// The words of the language, which are never the name of a variable.
const WORDS: [&str; 12] = [
    "if",
    "elif",
    "else",
    "endif",
    "foreach",
    "endforeach",
    "and",
    "or",
    "not",
    "in",
    "break",
    "continue",
];

/// The lines that are not understood come with the statements before them.
pub(super) fn read(text: &str) -> (Block, Vec<usize>) {
    let (tokens, mut lost) = tokens(text);
    let mut parser = Parser {
        tokens: &tokens,
        at: 0,
        depth: 0,
    };
    let mut all = Vec::new();
    while parser.at < tokens.len() {
        let start = parser.at;
        if let Some(mut statements) = parser.block(&[]) {
            all.append(&mut statements);
        }
        if parser.at < tokens.len() {
            // An error, or an `endif` without its `if`: the rest of the file is still read.
            lost.push(parser.line());
            parser.at = parser.at.max(start);
            while parser.at < tokens.len() && tokens[parser.at].1 != Token::NewLine {
                parser.at += 1;
            }
            parser.at += 1;
        }
    }
    (all.into(), lost)
}

fn tokens(text: &str) -> (Vec<(usize, Token)>, Vec<usize>) {
    let mut found = Vec::new();
    let mut lost = Vec::new();
    let mut line = 1;
    // Between brackets, a line can be cut anywhere.
    let mut open = 0usize;
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let here = line;
        match first {
            '\n' => {
                line += 1;
                if open == 0 {
                    found.push((here, Token::NewLine));
                }
                rest = &rest[1..];
                continue;
            }
            '#' => {
                rest = &rest[rest.find('\n').unwrap_or(rest.len())..];
                continue;
            }
            '\\' if rest[1..]
                .trim_start_matches([' ', '\t', '\r'])
                .starts_with('\n') =>
            {
                line += 1;
                rest = &rest[rest.find('\n').map_or(rest.len(), |at| at + 1)..];
                continue;
            }
            _ if first.is_whitespace() => {
                rest = &rest[first.len_utf8()..];
                continue;
            }
            _ => {}
        }
        let is_format = rest.starts_with("f'");
        let quoted = if is_format { &rest[1..] } else { rest };
        if let Some(inside) = quoted.strip_prefix("'''") {
            let end = inside.find("'''").unwrap_or(inside.len());
            line += inside[..end].matches('\n').count();
            found.push((here, Token::Text(inside[..end].into(), is_format)));
            rest = inside.get(end + 3..).unwrap_or_default();
            continue;
        }
        if let Some(inside) = quoted.strip_prefix('\'') {
            let (value, length) = quoted_text(inside);
            line += inside[..length].matches('\n').count();
            found.push((here, Token::Text(value.into(), is_format)));
            rest = &inside[length..];
            continue;
        }
        if first.is_ascii_digit() {
            let is_part = |one: char| one.is_ascii_alphanumeric();
            let end = rest.find(|one| !is_part(one)).unwrap_or(rest.len());
            found.push((here, Token::Number(number(&rest[..end]))));
            rest = &rest[end..];
            continue;
        }
        if first.is_ascii_alphabetic() || first == '_' {
            let is_part = |one: char| one.is_ascii_alphanumeric() || one == '_';
            let end = rest.find(|one| !is_part(one)).unwrap_or(rest.len());
            found.push((here, Token::Name(rest[..end].into())));
            rest = &rest[end..];
            continue;
        }
        let Some(symbol) = SYMBOLS.iter().find(|symbol| rest.starts_with(**symbol)) else {
            lost.push(here);
            rest = &rest[first.len_utf8()..];
            continue;
        };
        match *symbol {
            "(" | "[" | "{" => open += 1,
            ")" | "]" | "}" => open = open.saturating_sub(1),
            _ => {}
        }
        found.push((here, Token::Symbol(symbol)));
        rest = &rest[symbol.len()..];
    }
    found.push((line, Token::NewLine));
    (found, lost)
}

fn number(text: &str) -> i64 {
    let bases = [("0x", 16), ("0X", 16), ("0o", 8), ("0b", 2)];
    let mut bases = bases.iter();
    let found = bases.find_map(|(start, base)| {
        let digits = text.strip_prefix(start)?;
        i64::from_str_radix(digits, *base).ok()
    });
    found.or_else(|| text.parse().ok()).unwrap_or_default()
}

/// A text until its quote, and its length with this quote.
fn quoted_text(text: &str) -> (String, usize) {
    let mut found = String::new();
    let mut letters = text.char_indices();
    while let Some((at, letter)) = letters.next() {
        match letter {
            '\'' => return (found, at + 1),
            '\\' => match letters.next() {
                Some((_, 'n')) => found.push('\n'),
                Some((_, 't')) => found.push('\t'),
                Some((_, one @ ('\\' | '\''))) => found.push(one),
                Some((_, other)) => found.extend(['\\', other]),
                None => {}
            },
            _ => found.push(letter),
        }
    }
    (found, text.len())
}

struct Parser<'t> {
    tokens: &'t [(usize, Token)],
    at: usize,
    depth: usize,
}

/// The expressions inside each other.
const MAX_DEPTH: usize = 200;

impl Parser<'_> {
    fn line(&self) -> usize {
        let last = self.tokens.last();
        let here = self.tokens.get(self.at).or(last);
        here.map_or(1, |(line, _)| *line)
    }

    fn next(&self) -> Option<&Token> {
        self.tokens.get(self.at).map(|(_, token)| token)
    }

    fn take(&mut self, symbol: &str) -> bool {
        let is_it = matches!(self.next(), Some(Token::Symbol(other)) if *other == symbol);
        self.at += usize::from(is_it);
        is_it
    }

    fn is_word(&self, word: &str) -> bool {
        matches!(self.next(), Some(Token::Name(other)) if **other == *word)
    }

    fn take_word(&mut self, word: &str) -> bool {
        let is_it = self.is_word(word);
        self.at += usize::from(is_it);
        is_it
    }

    fn name(&mut self) -> Option<Rc<str>> {
        let Some(Token::Name(name)) = self.next() else {
            return None;
        };
        let name = name.clone();
        if WORDS.contains(&&*name) {
            return None;
        }
        self.at += 1;
        Some(name)
    }

    /// The statements until one of these words, or the end. `None` when one is not understood.
    fn block(&mut self, ends: &[&str]) -> Option<Vec<Statement>> {
        let mut found = Vec::new();
        loop {
            while self.next() == Some(&Token::NewLine) {
                self.at += 1;
            }
            if self.next().is_none() || ends.iter().any(|end| self.is_word(end)) {
                return Some(found);
            }
            let line = self.line();
            let start = self.at;
            let Some(kind) = self.statement() else {
                if ends.is_empty() {
                    self.at = self.at.max(start);
                    // What was read before stays.
                    return if found.is_empty() {
                        None
                    } else {
                        self.back(start, found)
                    };
                }
                return None;
            };
            found.push(Statement { line, kind });
            if self.next().is_some() && self.next() != Some(&Token::NewLine) {
                return if ends.is_empty() {
                    self.back(self.at, found)
                } else {
                    None
                };
            }
        }
    }

    fn back(&mut self, at: usize, found: Vec<Statement>) -> Option<Vec<Statement>> {
        self.at = at;
        Some(found)
    }

    fn statement(&mut self) -> Option<StatementKind> {
        if self.take_word("if") {
            let mut sides = Vec::new();
            let mut test = Some(self.expression()?);
            loop {
                let block = self.block(&["elif", "else", "endif"])?;
                sides.push((test.take(), block.into()));
                if self.take_word("elif") {
                    test = Some(self.expression()?);
                } else if !self.take_word("else") {
                    break;
                }
            }
            return self.take_word("endif").then_some(StatementKind::If(sides));
        }
        if self.take_word("foreach") {
            let mut names = vec![self.name()?];
            while self.take(",") {
                names.push(self.name()?);
            }
            if !self.take(":") {
                return None;
            }
            let list = self.expression()?;
            let block = self.block(&["endforeach"])?;
            let is_ended = self.take_word("endforeach");
            return is_ended.then(|| StatementKind::ForEach(names, list, block.into()));
        }
        if self.take_word("break") {
            return Some(StatementKind::Break);
        }
        if self.take_word("continue") {
            return Some(StatementKind::Continue);
        }
        let start = self.at;
        if let Some(name) = self.name() {
            if self.take("=") {
                return Some(StatementKind::Assign(name, self.expression()?));
            }
            if self.take("+=") {
                return Some(StatementKind::Append(name, self.expression()?));
            }
            self.at = start;
        }
        Some(StatementKind::Expression(self.expression()?))
    }

    fn expression(&mut self) -> Option<Node> {
        self.depth += 1;
        let found = if self.depth > MAX_DEPTH {
            None
        } else {
            self.choice()
        };
        self.depth -= 1;
        found
    }

    fn choice(&mut self) -> Option<Node> {
        let test = self.level(0)?;
        if !self.take("?") {
            return Some(test);
        }
        let yes = self.expression()?;
        if !self.take(":") {
            return None;
        }
        let no = self.expression()?;
        let expression = Expression::Choice(test.into(), yes.into(), no.into());
        Some(Node { expression })
    }

    /// The operators of a level, from the weakest ones.
    fn operator(&mut self, level: usize) -> Option<Operator> {
        let start = self.at;
        let found = match level {
            0 => self.take_word("or").then_some(Operator::Or),
            1 => self.take_word("and").then_some(Operator::And),
            2 => {
                let symbols = [
                    ("==", Operator::Same),
                    ("!=", Operator::Other),
                    ("<=", Operator::LessOrSame),
                    (">=", Operator::MoreOrSame),
                    ("<", Operator::Less),
                    (">", Operator::More),
                ];
                let symbol = symbols.iter().find(|(symbol, _)| self.take(symbol));
                match symbol {
                    Some((_, operator)) => Some(*operator),
                    None if self.take_word("in") => Some(Operator::In),
                    None => {
                        (self.take_word("not") && self.take_word("in")).then_some(Operator::NotIn)
                    }
                }
            }
            3 => match () {
                () if self.take("+") => Some(Operator::Add),
                () if self.take("-") => Some(Operator::Subtract),
                () => None,
            },
            _ => match () {
                () if self.take("*") => Some(Operator::Multiply),
                () if self.take("/") => Some(Operator::Divide),
                () if self.take("%") => Some(Operator::Rest),
                () => None,
            },
        };
        if found.is_none() {
            self.at = start;
        }
        found
    }

    fn level(&mut self, level: usize) -> Option<Node> {
        const LAST: usize = 4;
        if level > LAST {
            return self.single();
        }
        let mut left = self.level(level + 1)?;
        while let Some(operator) = self.operator(level) {
            // The right side can be on the next line, even without brackets.
            while self.next() == Some(&Token::NewLine) {
                self.at += 1;
            }
            let right = self.level(level + 1)?;
            let expression = Expression::Both(operator, left.into(), right.into());
            left = Node { expression };
        }
        Some(left)
    }

    fn single(&mut self) -> Option<Node> {
        if self.take_word("not") {
            let expression = Expression::Not(self.single()?.into());
            return Some(Node { expression });
        }
        if self.take("-") {
            let expression = Expression::Minus(self.single()?.into());
            return Some(Node { expression });
        }
        let mut found = self.start()?;
        loop {
            let expression = if self.take(".") {
                let name = self.name()?;
                if !self.take("(") {
                    return None;
                }
                Expression::Method(found.into(), name, self.arguments()?)
            } else if self.take("[") {
                let index = self.expression()?;
                if !self.take("]") {
                    return None;
                }
                Expression::Index(found.into(), index.into())
            } else {
                return Some(found);
            };
            found = Node { expression };
        }
    }

    fn start(&mut self) -> Option<Node> {
        let node = |expression| Some(Node { expression });
        if self.take("(") {
            let found = self.expression()?;
            return self.take(")").then_some(found);
        }
        if self.take("[") {
            let mut values = Vec::new();
            while !self.take("]") {
                values.push(self.expression()?);
                if !self.take(",") {
                    return if self.take("]") {
                        node(Expression::List(values))
                    } else {
                        None
                    };
                }
            }
            return node(Expression::List(values));
        }
        if self.take("{") {
            let mut values = Vec::new();
            while !self.take("}") {
                let key = self.expression()?;
                if !self.take(":") {
                    return None;
                }
                values.push((key, self.expression()?));
                if !self.take(",") {
                    return if self.take("}") {
                        node(Expression::Dictionary(values))
                    } else {
                        None
                    };
                }
            }
            return node(Expression::Dictionary(values));
        }
        let expression = match self.next()? {
            Token::Text(text, is_format) => Expression::Text {
                text: text.clone(),
                is_format: *is_format,
            },
            Token::Number(number) => Expression::Number(*number),
            Token::Name(name) => {
                let name = name.clone();
                if WORDS.contains(&&*name) {
                    return None;
                }
                self.at += 1;
                if self.take("(") {
                    return node(Expression::Call(name, self.arguments()?));
                }
                return node(match &*name {
                    "true" => Expression::Bool(true),
                    "false" => Expression::Bool(false),
                    _ => Expression::Name(name),
                });
            }
            _ => return None,
        };
        self.at += 1;
        node(expression)
    }

    /// What is after the `(`, with its `)`.
    fn arguments(&mut self) -> Option<Arguments> {
        let mut found = Arguments::default();
        while !self.take(")") {
            let start = self.at;
            let name = self.name();
            match name {
                Some(name) if self.take(":") => found.named.push((name, self.expression()?)),
                _ => {
                    self.at = start;
                    found.values.push(self.expression()?);
                }
            }
            if !self.take(",") {
                return self.take(")").then_some(found);
            }
        }
        Some(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statements() {
        let text = "project('a', 'c')\nx = ['a.c', # one\n  'b.c',\n]\nif not a.found() and b == 1\n  x += 'c.c'\n\
            elif x[0].startswith('a') ? true : false\nelse\n  foreach k, v : {'a': 1}\n    continue\n  endforeach\nendif\n\
            y = 'it\\'s' \\\n  + '''a\nb'''\nz = 1 not in [2]\nw = (a) or\n  (b)\n";
        let (found, lost) = read(text);
        assert!(lost.is_empty(), "{lost:?}");
        let lines: Vec<_> = found.iter().map(|one| one.line).collect();
        assert_eq!(lines, [1, 2, 5, 13, 16, 17]);
        let StatementKind::If(sides) = &found[2].kind else {
            panic!("{:?}", found[2]);
        };
        assert_eq!(sides.len(), 3);
        assert!(sides[2].0.is_none() && matches!(sides[2].1[0].kind, StatementKind::ForEach(..)));
    }

    /// A line that is not understood doesn't hide the others.
    #[test]
    fn errors() {
        let (found, lost) = read("a = 1\nb = = 2\nc = 3\n");
        assert_eq!((found.len(), lost), (2, vec![2]));
    }
}
