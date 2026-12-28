//! An option that is always on, or always off: its `#if`s go away, with the code that is never compiled any more.
//!
//! What stays keeps its text: `#if defined(OLD) && defined(FAST)` becomes `#if defined(FAST)`. A condition that isn't understood
//! doesn't change, and is said.

use std::ops::Range;

use c_linker::words::{word_around, words};
use c_parser::{DirectiveKind, Directives, Source, Token, TokenKind};

/// The macro of an option, and the value that it has everywhere from now on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settling {
    /// `CONFIG_SMP`, or `USE_JEMALLOC`.
    pub name: String,
    pub is_on: bool,
}

/// What changes in a file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settled {
    /// In order. Most of them take whole lines.
    pub edits: Vec<(Range<usize>, String)>,
    /// The code that goes away with them.
    pub gone: Vec<Range<usize>>,
    /// The places that still have the name, and why.
    pub left: Vec<(usize, &'static str)>,
}

/// What a test is, once the option is known.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Value {
    True,
    False,
    /// What is left of it.
    Text(Rest),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Rest {
    text: String,
    /// How strongly its parts hold together, from `||` to a name. `A > 2` is between `&&` and `!`.
    level: Level,
    is_changed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Level {
    Any,
    All,
    Compared,
    One,
}

impl Rest {
    /// As a part of something that holds more strongly.
    fn inside(&self, level: Level) -> String {
        match self.level < level {
            true => format!("({})", self.text),
            false => self.text.clone(),
        }
    }
}

impl Settling {
    /// The names that are known with it. In Linux, `CONFIG_X_MODULE` is for an option that is a module.
    fn value_of(&self, name: &str) -> Option<bool> {
        if name == self.name {
            return Some(self.is_on);
        }
        let module =
            self.name.starts_with("CONFIG_") && name.strip_suffix("_MODULE") == Some(&self.name);
        module.then_some(false)
    }

    fn is_known(&self, name: &str) -> bool {
        self.value_of(name).is_some()
    }

    /// Whether a text has the name.
    pub fn is_in(&self, text: &[u8]) -> bool {
        words(text, self.name.as_bytes()).next().is_some()
            || self.name.starts_with("CONFIG_")
                && words(text, format!("{}_MODULE", self.name).as_bytes())
                    .next()
                    .is_some()
    }
}

/// The test of an `#if`, that is being read.
struct Test<'t> {
    settling: &'t Settling,
    /// The words, with their offsets.
    words: Vec<(Range<usize>, String)>,
    text: &'t str,
    at: usize,
    /// Something has the name, and its value isn't known.
    is_strange: bool,
}

impl<'t> Test<'t> {
    fn new(settling: &'t Settling, text: &'t str) -> Self {
        let source = Source::new(text.as_bytes());
        let tokens = source.tokens();
        let words = tokens.iter().filter(|token| token.kind.is_significant());
        let words = words.map(|token| {
            let word = String::from_utf8_lossy(&source.text(token)).into_owned();
            (token.start()..token.end(), word)
        });
        Self {
            words: words.collect(),
            settling,
            text,
            at: 0,
            is_strange: false,
        }
    }

    fn next(&self) -> &str {
        self.words.get(self.at).map_or("", |(_, word)| word)
    }

    fn is_end(&self, at: usize) -> bool {
        let word = self.words.get(at).map(|(_, word)| &**word);
        matches!(word, None | Some("&&" | "||" | ")"))
    }

    fn written(&self, first: usize) -> String {
        let range = self.words[first].0.start..self.words[self.at - 1].0.end;
        one_line(&self.text[range])
    }

    /// `None` when it isn't understood.
    fn read(mut self) -> (Option<Value>, bool) {
        let found = self.any().filter(|_| self.at == self.words.len());
        (found, self.is_strange)
    }

    fn any(&mut self) -> Option<Value> {
        self.parts("||", Level::Any, Self::all)
    }

    fn all(&mut self) -> Option<Value> {
        self.parts("&&", Level::All, Self::one)
    }

    fn parts(
        &mut self,
        sign: &str,
        level: Level,
        read: impl Fn(&mut Self) -> Option<Value>,
    ) -> Option<Value> {
        // One true part is enough for `||`, and one false part for `&&`.
        let (enough, nothing) = match level {
            Level::Any => (Value::True, Value::False),
            _ => (Value::False, Value::True),
        };
        let mut rest: Vec<Rest> = Vec::new();
        let (mut count, mut is_enough) = (0, false);
        loop {
            count += 1;
            match read(self)? {
                Value::Text(one) => rest.push(one),
                other => is_enough |= other == enough,
            }
            if self.next() != sign {
                break;
            }
            self.at += 1;
        }
        if is_enough {
            return Some(enough);
        }
        Some(match &rest[..] {
            [] => nothing,
            [one] => Value::Text(Rest {
                is_changed: one.is_changed || count > 1,
                ..one.clone()
            }),
            _ => {
                let parts: Vec<String> = rest.iter().map(|one| one.inside(level)).collect();
                Value::Text(Rest {
                    text: parts.join(&format!(" {sign} ")),
                    level,
                    is_changed: rest.len() < count || rest.iter().any(|one| one.is_changed),
                })
            }
        })
    }

    fn one(&mut self) -> Option<Value> {
        let first = self.at;
        if self.next() == "!" {
            self.at += 1;
            let value = self.one()?;
            return Some(match value {
                Value::True => Value::False,
                Value::False => Value::True,
                Value::Text(rest) => Value::Text(Rest {
                    text: match rest.is_changed {
                        true => format!("!{}", rest.inside(Level::One)),
                        false => self.written(first),
                    },
                    level: Level::One,
                    is_changed: rest.is_changed,
                }),
            });
        }
        if self.next() == "(" {
            self.at += 1;
            let value = self.any();
            if let Some(value) = value.filter(|_| self.next() == ")" && self.is_end(self.at + 1)) {
                self.at += 1;
                return Some(match value {
                    Value::Text(rest) if !rest.is_changed => Value::Text(Rest {
                        text: self.written(first),
                        level: Level::One,
                        is_changed: false,
                    }),
                    other => other,
                });
            }
            self.at = first;
        }
        self.name(first)
    }

    /// `defined(A)`, `A`, `IS_ENABLED(A)` or `A >= 3`.
    fn name(&mut self, first: usize) -> Option<Value> {
        let mut depth = 0;
        let mut level = Level::One;
        while let Some((_, word)) = self.words.get(self.at) {
            match &**word {
                "(" => depth += 1,
                ")" if depth > 0 => depth -= 1,
                "&&" | "||" | ")" if depth == 0 => break,
                // `A ? B : C`
                "?" | ":" => return None,
                _ if depth == 0
                    && !word.starts_with(|one: char| one.is_alphanumeric() || one == '_') =>
                {
                    level = Level::Compared;
                }
                _ => {}
            }
            self.at += 1;
        }
        if self.at == first {
            return None;
        }
        let own: Vec<&str> = self.words[first..self.at]
            .iter()
            .map(|(_, word)| &**word)
            .collect();
        let truth = |is_true: bool| Some(if is_true { Value::True } else { Value::False });
        let value = |name: &str| self.settling.value_of(name);
        match own[..] {
            ["defined", "(", name, ")"] | ["defined", name] if self.settling.is_known(name) => {
                return truth(value(name)?);
            }
            [name] if self.settling.is_known(name) => return truth(value(name)?),
            ["IS_ENABLED" | "IS_BUILTIN" | "IS_REACHABLE", "(", name, ")"]
                if self.settling.is_known(name) =>
            {
                return truth(value(name)?);
            }
            ["IS_MODULE", "(", name, ")"] if self.settling.is_known(name) => {
                return Some(Value::False);
            }
            _ => {}
        }
        if own.iter().any(|word| self.settling.is_known(word)) {
            match self.compared(&own) {
                Some(is_true) => return truth(is_true),
                None => self.is_strange = true,
            }
        }
        Some(Value::Text(Rest {
            text: self.written(first),
            level,
            is_changed: false,
        }))
    }

    /// `A >= 3`, for an option that is off: a macro that isn't defined is 0. Nothing says its value when it is on.
    fn compared(&self, own: &[&str]) -> Option<bool> {
        let number = |word: &str| -> Option<i64> {
            match self.settling.value_of(word) {
                Some(false) => Some(0),
                // `CONFIG_X` is 1, and another macro can be anything.
                Some(true) if word.starts_with("CONFIG_") => Some(1),
                Some(true) => None,
                None => word.trim_end_matches(['L', 'l', 'U', 'u']).parse().ok(),
            }
        };
        let [one, sign, other] = own else {
            return None;
        };
        let (one, other) = (number(one)?, number(other)?);
        Some(match *sign {
            "==" => one == other,
            "!=" => one != other,
            "<" => one < other,
            ">" => one > other,
            "<=" => one <= other,
            ">=" => one >= other,
            _ => return None,
        })
    }
}

/// A test that is written on several lines.
fn one_line(text: &str) -> String {
    if !text.contains('\n') {
        return text.to_owned();
    }
    let parts = text.split("\\\n").map(str::trim);
    parts.collect::<Vec<_>>().join(" ").replace('\n', " ")
}

/// A line that starts with `#`.
#[derive(Clone, Debug)]
struct Line {
    /// The whole lines, with the last line break and the comments.
    lines: Range<usize>,
    /// Without the comment after it.
    code: Range<usize>,
    kind: LineKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum LineKind {
    /// `if`, `ifdef`, `ifndef`, `elif`, `elifdef`, `elifndef` or `else`, then its test.
    Branch(String, String),
    End,
}

/// `#if` to `#endif`.
struct Group {
    branches: Vec<Line>,
    end: Line,
    /// What is inside each branch.
    inside: Vec<Vec<Group>>,
}

fn lines_of(text: &[u8], source: &Source, tokens: &[Token], directives: &Directives) -> Vec<Line> {
    let mut found = Vec::new();
    for one in &directives.list {
        let kind = match one.kind {
            DirectiveKind::Branch(_) => {
                let first = tokens.partition_point(|token| token.start() <= one.start);
                let mut words = tokens[first..]
                    .iter()
                    .filter(|token| token.kind.is_significant());
                let Some(word) = words.next() else {
                    continue;
                };
                let test = text.get(word.end()..one.end).unwrap_or_default();
                let test = String::from_utf8_lossy(test).trim().to_owned();
                LineKind::Branch(
                    String::from_utf8_lossy(&source.text(word)).into_owned(),
                    test,
                )
            }
            DirectiveKind::Endif => LineKind::End,
            _ => continue,
        };
        let start = text[..one.start]
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |at| at + 1);
        // A comment after it can take several lines.
        let after = tokens.partition_point(|token| token.start() < one.end);
        let mut after = tokens[after..].iter();
        let end = after.find(|token| token.kind == TokenKind::Newline);
        let end = end.map_or(text.len(), Token::end);
        found.push(Line {
            lines: start..end,
            code: one.start..one.end,
            kind,
        });
    }
    found
}

/// Puts the lines in groups. `None` when some `#endif`s are missing.
fn groups_of(lines: &mut std::iter::Peekable<impl Iterator<Item = Line>>) -> Option<Vec<Group>> {
    let mut found = Vec::new();
    while let Some(first) = lines
        .next_if(|line| matches!(&line.kind, LineKind::Branch(word, _) if word.starts_with("if")))
    {
        let mut branches = vec![first];
        let mut inside = Vec::new();
        let end = loop {
            inside.push(groups_of(lines)?);
            let next = lines.next()?;
            match next.kind {
                LineKind::End => break next,
                LineKind::Branch(..) => branches.push(next),
            }
        };
        found.push(Group {
            branches,
            end,
            inside,
        });
    }
    Some(found)
}

struct Writer<'t> {
    text: &'t [u8],
    settling: &'t Settling,
    out: Settled,
}

impl Writer<'_> {
    /// Removes whole lines. Between two empty lines, one of them goes too.
    fn remove(&mut self, lines: Range<usize>, is_code: bool) {
        if lines.is_empty() {
            return;
        }
        if is_code {
            self.out.gone.push(lines.clone());
        }
        self.out.edits.push((lines, String::new()));
    }

    /// The test of a branch.
    fn test(&mut self, line: &Line) -> (String, Value) {
        let LineKind::Branch(word, test) = &line.kind else {
            unreachable!("only the branches are asked");
        };
        let same = || {
            Value::Text(Rest {
                text: test.clone(),
                level: Level::One,
                is_changed: false,
            })
        };
        if word == "else" {
            return (word.clone(), Value::True);
        }
        if word.ends_with("def") {
            let name = test.split_whitespace().next().unwrap_or_default();
            let Some(is_on) = self.settling.value_of(name) else {
                return (word.clone(), same());
            };
            let is_true = is_on != word.ends_with("ndef");
            return (
                word.clone(),
                if is_true { Value::True } else { Value::False },
            );
        }
        if !self.settling.is_in(test.as_bytes()) {
            return (word.clone(), same());
        }
        let (value, is_strange) = Test::new(self.settling, test).read();
        if value.is_none() || is_strange {
            self.out
                .left
                .push((line.code.start, "this test isn't clear"));
        }
        (word.clone(), value.unwrap_or_else(same))
    }

    fn groups(&mut self, groups: &[Group]) {
        for group in groups {
            self.group(group);
        }
    }

    fn group(&mut self, group: &Group) {
        let mut tests: Vec<(String, Value)> = Vec::new();
        for line in &group.branches {
            tests.push(self.test(line));
        }
        // Nothing here depends on the option.
        let is_same = tests.iter().all(|(word, value)| match value {
            Value::Text(rest) => !rest.is_changed,
            Value::True => word == "else",
            Value::False => false,
        });
        if is_same {
            group.inside.iter().for_each(|inside| self.groups(inside));
            return;
        }
        let next_of = |number: usize| {
            group
                .branches
                .get(number + 1)
                .unwrap_or(&group.end)
                .lines
                .start
        };
        // Whether a branch before this one can be the right one.
        let mut has_other = false;
        let mut is_over = false;
        for (number, line) in group.branches.iter().enumerate() {
            let (word, value) = &tests[number];
            let content = line.lines.end..next_of(number);
            if is_over || *value == Value::False {
                self.remove(line.lines.start..content.end, true);
                continue;
            }
            match value {
                Value::True if !has_other => {
                    self.remove(line.lines.clone(), false);
                    is_over = true;
                }
                Value::True => {
                    if word != "else" {
                        self.replace(line, "else".into());
                    }
                    is_over = true;
                }
                Value::Text(rest) => {
                    let starts = !has_other && word.starts_with("el");
                    if rest.is_changed || starts {
                        let word = match (starts, &**word) {
                            (true, word) => word.trim_start_matches("el"),
                            (false, word) => word,
                        };
                        self.replace(line, format!("{word} {}", rest.text));
                    }
                    has_other = true;
                }
                Value::False => unreachable!("it is already gone"),
            }
            self.groups(&group.inside[number]);
        }
        if !has_other {
            self.remove(group.end.lines.clone(), false);
        }
    }

    /// Writes a line again, with the spaces around its `#`.
    fn replace(&mut self, line: &Line, new: String) {
        let old = &self.text[line.code.clone()];
        let spaces = old[1..]
            .iter()
            .take_while(|byte| byte.is_ascii_whitespace())
            .count();
        self.out
            .edits
            .push((line.code.start + 1 + spaces..line.code.end, new));
    }
}

/// The macro at an offset of the test of an `#if`: an option that can be settled. Not the guard of a header.
pub fn tested_macro(path: &str, text: &[u8], offset: usize) -> Option<String> {
    let word = word_around(text, offset)?;
    let source = Source::of_file(path, text);
    let tokens = source.tokens();
    let directives = Directives::read(&source, &tokens);
    let mut tests = directives.list.iter();
    let test = tests.find(|one| {
        matches!(one.kind, DirectiveKind::Branch(_)) && (one.start..one.end).contains(&word.start)
    })?;
    let is_guard = directives
        .guards()
        .any(|guard| *guard.as_bytes() == text[word.clone()]);
    let own = std::str::from_utf8(&text[word.clone()]).ok()?;
    // The word of the directive itself, `defined`, or a macro that has arguments.
    let is_first = text[test.start..word.start]
        .iter()
        .all(|byte| matches!(byte, b'#' | b' ' | b'\t'));
    let is_called = text[word.end..].trim_ascii_start().starts_with(b"(");
    let is_name = own.starts_with(|one: char| one.is_alphabetic() || one == '_');
    (is_name && !is_first && !is_called && !is_guard && own != "defined").then(|| own.to_owned())
}

/// Settles an option in a file that the preprocessor of C reads: a `.c`, a `.h`, or an assembly file.
pub fn settle(path: &str, text: &[u8], settling: &Settling) -> Settled {
    if !settling.is_in(text) {
        return Settled::default();
    }
    let source = Source::of_file(path, text);
    let tokens = source.tokens();
    let directives = Directives::read(&source, &tokens);
    let mut writer = Writer {
        text,
        settling,
        out: Settled::default(),
    };
    let lines = lines_of(text, &source, &tokens, &directives);
    let count = lines.len();
    let mut lines = lines.into_iter().peekable();
    match groups_of(&mut lines).filter(|_| lines.peek().is_none()) {
        Some(groups) => writer.groups(&groups),
        None if count > 0 => writer
            .out
            .left
            .push((0, "its `#if`s and its `#endif`s don't match")),
        None => {}
    }
    let mut out = writer.out;
    out.edits.sort_by_key(|(range, _)| (range.start, range.end));
    let is_gone = |at: usize| {
        out.edits
            .iter()
            .any(|(range, new)| new.is_empty() && range.contains(&at))
    };
    let mut others: Vec<(Range<usize>, String)> = Vec::new();
    // `#define OLD 1` and `#undef OLD`.
    let mut conditions: Vec<Range<usize>> = Vec::new();
    for one in &directives.list {
        let name = match &one.kind {
            DirectiveKind::Define(defined) => &defined.name,
            DirectiveKind::Undef(name) | DirectiveKind::BuildDefine(name) => name,
            DirectiveKind::Branch(_) => {
                conditions.push(one.start..one.end);
                continue;
            }
            _ => continue,
        };
        if *source.text(name) == *settling.name.as_bytes() && !is_gone(one.start) {
            let start = text[..one.start]
                .iter()
                .rposition(|byte| *byte == b'\n')
                .map_or(0, |at| at + 1);
            let end = text[one.end..]
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(text.len(), |at| one.end + at + 1);
            others.push((start..end, String::new()));
        }
    }
    // What is in the code.
    let significant: Vec<&Token> = tokens
        .iter()
        .filter(|token| token.kind.is_significant())
        .collect();
    for (number, token) in significant.iter().enumerate() {
        let word = source.text(token);
        let is_it = token.kind == TokenKind::Word
            && std::str::from_utf8(&word).is_ok_and(|word| settling.is_known(word));
        let at = token.start();
        let is_done =
            |list: &[(Range<usize>, String)]| list.iter().any(|(range, _)| range.contains(&at));
        if !is_it
            || is_done(&out.edits)
            || is_done(&others)
            || conditions.iter().any(|one| one.contains(&at))
        {
            continue;
        }
        let is = |number: Option<usize>, all: &[&str]| {
            let token = number.and_then(|number| significant.get(number));
            token.is_some_and(|token| all.iter().any(|one| *source.text(token) == *one.as_bytes()))
        };
        let is_test = is(number.checked_sub(1), &["("]) && is(Some(number + 1), &[")"]);
        let before = number.checked_sub(2);
        if is_test
            && is(
                before,
                &["IS_ENABLED", "IS_BUILTIN", "IS_REACHABLE", "IS_MODULE"],
            )
        {
            let is_on =
                settling.is_on && !is(before, &["IS_MODULE"]) && *word == *settling.name.as_bytes();
            let start = significant[number - 2].start();
            let new = if is_on { "1" } else { "0" };
            others.push((start..significant[number + 1].end(), new.to_owned()));
        } else {
            out.left.push((at, "its value is used there"));
        }
    }
    let comments = tokens
        .iter()
        .filter(|token| matches!(token.kind, TokenKind::LineComment | TokenKind::BlockComment));
    for comment in comments {
        let mut places = words(
            &text[comment.start()..comment.end()],
            settling.name.as_bytes(),
        );
        let is_gone = out
            .edits
            .iter()
            .any(|(range, new)| new.is_empty() && range.contains(&comment.start()));
        if let Some(place) = places.next().filter(|_| !is_gone) {
            out.left
                .push((comment.start() + place.start, "a comment is about it"));
        }
    }
    out.edits.append(&mut others);
    out.edits.sort_by_key(|(range, _)| (range.start, range.end));
    join_empty_lines(text, &mut out.edits);
    out.left.sort();
    out
}

/// Where a part goes away between two empty lines, only one of them stays.
fn join_empty_lines(text: &[u8], edits: &mut Vec<(Range<usize>, String)>) {
    // Those that follow each other are one.
    let mut joined: Vec<(Range<usize>, String)> = Vec::new();
    for (range, new) in edits.drain(..) {
        match joined
            .last_mut()
            .filter(|(last, known)| last.end == range.start && known.is_empty() && new.is_empty())
        {
            Some((last, _)) => last.end = range.end,
            None => joined.push((range, new)),
        }
    }
    let is_empty_before =
        |at: usize| at == 0 || text[..at].ends_with(b"\n\n") || text[..at] == *b"\n";
    for number in 0..joined.len() {
        let (range, new) = &joined[number];
        let takes_lines = new.is_empty() && text.get(range.end - 1) == Some(&b'\n');
        let next = joined
            .get(number + 1)
            .map_or(text.len(), |(next, _)| next.start);
        if takes_lines
            && is_empty_before(range.start)
            && text.get(range.end) == Some(&b'\n')
            && range.end < next
        {
            joined[number].0.end += 1;
        }
    }
    *edits = joined;
}
