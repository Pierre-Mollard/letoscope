//! Reads a build script, such as `build.sh`, for all the configurations at once: both sides of an `if` are read, each with
//! its condition. Nothing is run.
//!
//! The commands are those of a recipe, and are read by the same code. Only what a script adds is here: its variables, `if`,
//! `case`, the loops, the functions and the folder of `cd`.

use std::rc::Rc;

use super::commands::{Folders, change_folder};
use super::evaluator::{Assign, Evaluator};
use super::shell;
use super::template::Template;
use super::variables::Variable;
use super::walk::Ran;
use crate::Place;
use crate::conditions::{Test, Unknown, When};
use crate::hash::HashMap;
use crate::text::Text;

/// Functions and scripts inside each other.
const MAX_DEPTH: usize = 20;

/// The commands of one script, with those of its loops and of its functions.
const MAX_COMMANDS: usize = 5000;

/// What the conditions of one script can take. More is a script that tries hundreds of combinations.
const MAX_SIZE: usize = 100_000;

/// The arguments that are looked at.
const MOST_ARGUMENTS: usize = 9;

/// Whether a file is a script, from its name.
pub(crate) fn is_script(path: &str) -> bool {
    path.ends_with(".sh") || path.ends_with(".bash")
}

#[derive(Clone, Debug, PartialEq)]
enum Kind {
    /// As it is written, with its quotes.
    Word(Rc<str>),
    /// `;`, `&&`, `(`... The end of a line is `;`.
    Sign(&'static str),
}

#[derive(Clone, Debug)]
struct Token {
    kind: Kind,
    line: usize,
}

struct Script<'e, 'p, 'c> {
    all: &'e mut Evaluator<'p, 'c>,
    path: Rc<str>,
    tokens: Rc<[Token]>,
    at: usize,
    /// Where the commands run.
    folders: Folders,
    /// When the script is already over: `exit`.
    over: When,
    /// The first token of each function, with its tokens.
    functions: HashMap<Rc<str>, (Rc<[Token]>, usize)>,
    found: Vec<Ran>,
    count: usize,
    /// The size of the conditions when it starts.
    size: usize,
    depth: usize,
    /// In a loop that looks at the arguments, one after the other.
    is_each_argument: bool,
}

/// Reads a script, from the folder where it is started.
pub(crate) fn read(all: &mut Evaluator, path: &str) -> Vec<Ran> {
    let Some(text) = all.files.text(path) else {
        return Vec::new();
    };
    all.file = path.into();
    all.is_recipe = true;
    for number in 1..=MOST_ARGUMENTS {
        let name: Rc<str> = number.to_string().into();
        if !all.variables.contains_key(&name) {
            let argument = Unknown::Option(format!("${number}").into());
            let argument = all.conditions.unknown(argument);
            let argument = Text::unknown(all.conditions, argument);
            all.variables.insert(name, Variable::done(argument));
        }
    }
    let folders = vec![(When::ALWAYS, Some(all.folder.to_string()))];
    let size = all.conditions.size();
    let mut script = Script {
        size,
        all,
        path: path.into(),
        tokens: tokens(&text).into(),
        at: 0,
        folders,
        over: When::NEVER,
        functions: HashMap::default(),
        found: Vec::new(),
        count: 0,
        depth: 0,
        is_each_argument: false,
    };
    while script.at < script.tokens.len() {
        script.list(When::ALWAYS, &[]);
        // A word that closes nothing.
        script.at += 1;
    }
    script.found
}

impl Script<'_, '_, '_> {
    fn kind(&self) -> Option<&Kind> {
        self.tokens.get(self.at).map(|token| &token.kind)
    }

    fn is_sign(&self, sign: &str) -> bool {
        matches!(self.kind(), Some(Kind::Sign(other)) if *other == sign)
    }

    fn word(&self) -> Option<Rc<str>> {
        match self.kind() {
            Some(Kind::Word(word)) => Some(word.clone()),
            _ => None,
        }
    }

    fn is_word(&self, word: &str) -> bool {
        matches!(self.kind(), Some(Kind::Word(other)) if **other == *word)
    }

    fn skip_ends(&mut self) {
        while self.is_sign(";") {
            self.at += 1;
        }
    }

    /// Reads the commands until one of these words. Gives when the last one succeeds.
    fn list(&mut self, when: When, ends: &[&str]) -> When {
        let mut succeeds = When::ALWAYS;
        loop {
            self.skip_ends();
            let is_end = match self.kind() {
                None | Some(Kind::Sign(")" | ";;")) => true,
                Some(Kind::Word(word)) => ends.contains(&&**word),
                Some(Kind::Sign(_)) => false,
            };
            if is_end {
                return succeeds;
            }
            let before = self.at;
            let now = self.all.conditions.without(when, self.over);
            succeeds = self.chain(now);
            if self.at == before {
                self.at += 1;
            }
        }
    }

    /// `a && b || c`. A command succeeds, unless it is a test.
    fn chain(&mut self, when: When) -> When {
        let mut succeeds = self.pipe(when);
        loop {
            let is_and = self.is_sign("&&");
            if !is_and && !self.is_sign("||") {
                return succeeds;
            }
            self.at += 1;
            self.skip_ends();
            let here = match is_and {
                true => self.all.conditions.and(when, succeeds),
                false => self.all.conditions.without(when, succeeds),
            };
            let next = self.pipe(here);
            succeeds = match is_and {
                true => self.all.conditions.and(succeeds, next),
                false => self.all.conditions.or(succeeds, next),
            };
        }
    }

    fn pipe(&mut self, when: When) -> When {
        let mut is_not = false;
        while self.is_word("!") {
            is_not = !is_not;
            self.at += 1;
        }
        let mut succeeds = self.command(when);
        while self.is_sign("|") {
            self.at += 1;
            self.skip_ends();
            succeeds = self.command(when);
        }
        match is_not {
            true => self.all.conditions.not(succeeds),
            false => succeeds,
        }
    }

    /// Goes after a word, when it is there.
    fn after(&mut self, word: &str) {
        if self.is_word(word) {
            self.at += 1;
        }
    }

    fn command(&mut self, when: When) -> When {
        if self.is_sign("(") {
            self.at += 1;
            let folders = self.folders.clone();
            let succeeds = self.list(when, &[]);
            self.folders = folders;
            if self.is_sign(")") {
                self.at += 1;
            }
            return succeeds;
        }
        let Some(word) = self.word() else {
            return When::ALWAYS;
        };
        match &*word {
            "{" => {
                self.at += 1;
                let succeeds = self.list(when, &["}"]);
                self.after("}");
                succeeds
            }
            "if" => self.choice(when),
            "case" => self.cases(when),
            "for" | "select" => self.each(when),
            "while" | "until" => {
                self.at += 1;
                self.list(When::NEVER, &["do"]);
                self.after("do");
                let around = std::mem::replace(&mut self.is_each_argument, true);
                self.list(when, &["done"]);
                self.is_each_argument = around;
                self.after("done");
                When::ALWAYS
            }
            "function" => {
                self.at += 1;
                self.function()
            }
            _ if matches!(
                self.tokens.get(self.at + 1).map(|next| &next.kind),
                Some(Kind::Sign("("))
            ) =>
            {
                self.function()
            }
            _ => self.simple(when),
        }
    }

    /// `if a; then b; elif c; then d; else e; fi`
    fn choice(&mut self, when: When) -> When {
        let mut left = when;
        loop {
            // `if` or `elif`
            self.at += 1;
            let is_true = self.list(left, &["then"]);
            self.after("then");
            let here = self.all.conditions.and(left, is_true);
            self.list(here, &["elif", "else", "fi"]);
            left = self.all.conditions.without(left, is_true);
            if !self.is_word("elif") {
                break;
            }
        }
        if self.is_word("else") {
            self.at += 1;
            self.list(left, &["fi"]);
        }
        self.after("fi");
        When::ALWAYS
    }

    /// `case $1 in debug|release) a ;; *) b ;; esac`
    fn cases(&mut self, when: When) -> When {
        self.at += 1;
        let value = self.word().unwrap_or_default();
        let value = self.plain(&value, when);
        self.at += 1;
        self.skip_ends();
        self.after("in");
        let mut left = when;
        loop {
            while self.is_sign(";") || self.is_sign(";;") || self.is_sign("(") {
                self.at += 1;
            }
            if self.kind().is_none() || self.is_word("esac") {
                break;
            }
            let mut is_it = When::NEVER;
            while let Some(pattern) = self.word() {
                let is_this = self.is_like(&value, &pattern, left);
                is_it = self.all.conditions.or(is_it, is_this);
                self.at += 1;
                if self.is_sign("|") {
                    self.at += 1;
                }
            }
            if self.is_sign(")") {
                self.at += 1;
            }
            let here = self.all.conditions.and(left, is_it);
            // Another argument can be another one.
            if !self.is_each_argument {
                left = self.all.conditions.without(left, is_it);
            }
            self.list(here, &["esac"]);
            if self.is_sign(")") {
                self.at += 1;
            }
        }
        self.after("esac");
        When::ALWAYS
    }

    fn is_like(&mut self, value: &Text, pattern: &str, when: When) -> When {
        if pattern == "*" {
            return When::ALWAYS;
        }
        if self.is_each_argument {
            let pattern = unquoted(pattern);
            return self.other(format!("an argument is {pattern}"));
        }
        let is_pattern = pattern.contains(['*', '?', '[']);
        if !is_pattern {
            let pattern = self.plain(pattern, when);
            return self.all.are_equal(value, &pattern, when);
        }
        let shown = value.describe(self.all.conditions);
        self.other(format!("{shown} is like {pattern}"))
    }

    fn other(&mut self, text: String) -> When {
        self.all.conditions.test(Test::Other(text.into()))
    }

    /// `for a in b c; do d; done`: once for each value.
    fn each(&mut self, when: When) -> When {
        self.at += 1;
        let name = self.word();
        self.at += 1;
        self.skip_ends();
        let mut values = Vec::new();
        if self.is_word("in") {
            self.at += 1;
            while let Some(word) = self.word() {
                if !word.contains("$@") && !word.contains("$*") {
                    let text = self.text(&word, when);
                    values.extend(self.all.words(&text));
                }
                self.at += 1;
            }
        }
        // `for ((i = 0; i < 3; i++))`
        while self.kind().is_some() && !self.is_word("do") {
            self.at += 1;
        }
        self.after("do");
        let start = self.at;
        for value in &values {
            let here = self.all.conditions.and(when, value.when);
            if here == When::NEVER {
                continue;
            }
            if let Some(name) = &name {
                let value = Text::literal(value.text.clone());
                self.all
                    .variables
                    .insert(name.clone(), Variable::done(value));
            }
            self.at = start;
            self.list(here, &["done"]);
        }
        if self.at == start {
            // `for option in "$@"`
            let around = std::mem::replace(&mut self.is_each_argument, true);
            let when = if values.is_empty() { when } else { When::NEVER };
            self.list(when, &["done"]);
            self.is_each_argument = around;
        }
        self.after("done");
        When::ALWAYS
    }

    /// `name() { ... }`: only kept, until something calls it.
    fn function(&mut self) -> When {
        let name = self.word().unwrap_or_default();
        self.at += 1;
        while self.is_sign("(") || self.is_sign(")") || self.is_sign(";") {
            self.at += 1;
        }
        self.functions.insert(name, (self.tokens.clone(), self.at));
        self.command(When::NEVER);
        When::ALWAYS
    }

    /// A command, with its arguments and what it writes in a file.
    fn simple(&mut self, when: When) -> When {
        let line = self.tokens[self.at].line;
        let mut words: Vec<Rc<str>> = Vec::new();
        loop {
            match self.kind() {
                Some(Kind::Word(word)) => words.push(word.clone()),
                Some(Kind::Sign(">")) => self.at += 1,
                // Parentheses that a program reads itself: `find . ( -name a )`.
                Some(Kind::Sign("(")) if !words.is_empty() => {}
                _ => break,
            }
            self.at += 1;
        }
        self.count += 1;
        if when == When::NEVER || self.count > MAX_COMMANDS {
            return When::ALWAYS;
        }
        if self.all.conditions.size() - self.size > MAX_SIZE {
            self.count = MAX_COMMANDS;
            self.all
                .report("a script with too many conditions: its end is not read");
            return When::ALWAYS;
        }
        self.all.place = Place {
            file: (&*self.path).into(),
            line,
        };
        self.all.work = 0;
        let start = words.iter().position(|word| assigned(word).is_none());
        let is_declared = |word: &str| {
            matches!(
                word,
                "export" | "local" | "declare" | "readonly" | "typeset"
            )
        };
        let Some(start) = start else {
            for word in &words {
                self.assign(word, when, false);
            }
            return When::ALWAYS;
        };
        let (given, words) = words.split_at(start);
        match &*words[0] {
            first if is_declared(first) => {
                for word in &words[1..] {
                    self.assign(word, when, first == "export");
                }
                return When::ALWAYS;
            }
            "exit" | "return" => {
                if self.depth == 0 || &*words[0] == "exit" {
                    self.over = self.all.conditions.or(self.over, when);
                }
                return When::ALWAYS;
            }
            "[" | "[[" | "test" => return self.test(&words[1..], when),
            "true" | ":" => return When::ALWAYS,
            "shift" => {
                self.shift();
                return When::ALWAYS;
            }
            "false" => return When::NEVER,
            "." | "source" => {
                if let Some(path) = words.get(1).and_then(|path| self.file(path, when)) {
                    let text = self.all.files.text(&path).unwrap_or_default();
                    self.all.included.insert(path.as_str().into());
                    self.inside(tokens(&text).into(), 0, when);
                }
                return When::ALWAYS;
            }
            name => {
                if let Some((tokens, at)) = self.functions.get(name).cloned() {
                    self.call(tokens, at, &words[1..], when);
                    return When::ALWAYS;
                }
            }
        }
        // `CFLAGS=-g make`: nearly the same as `make CFLAGS=-g`.
        let is_make = words[0].contains("make") || words[0].contains("MAKE");
        let given = given.iter().filter(|_| is_make);
        let all: Vec<&str> = words.iter().chain(given).map(|word| &**word).collect();
        let text = all.join(" ");
        let expanded = self.text(&text, when);
        let Some(commands) = shell::commands(self.all.conditions, &expanded) else {
            self.all.report("a command with too many different values");
            return When::ALWAYS;
        };
        if matches!(&*words[0], "cd" | "pushd") {
            for mut command in commands.list {
                command.when = self.all.conditions.and(command.when, when);
                change_folder(self.all, &command, &mut self.folders);
            }
            return When::ALWAYS;
        }
        self.found.push(Ran {
            target: self.path.clone(),
            place: self.all.place.clone(),
            when,
            commands,
            folders: Some(self.folders.clone()),
        });
        // In an `if`, nobody knows whether it succeeds.
        match is_question(&words[0]) {
            true => {
                let shown = expanded.describe(self.all.conditions);
                self.other(format!("`{shown}` succeeds"))
            }
            false => When::ALWAYS,
        }
    }

    /// `$2` is now `$1`.
    fn shift(&mut self) {
        for number in 1..=MOST_ARGUMENTS {
            let next = self.all.variables.get(&*(number + 1).to_string());
            let next = next.cloned().unwrap_or_default();
            self.all.variables.insert(number.to_string().into(), next);
        }
    }

    /// Reads other tokens, in the same script.
    fn inside(&mut self, tokens: Rc<[Token]>, at: usize, when: When) {
        if self.depth >= MAX_DEPTH {
            return;
        }
        let tokens = std::mem::replace(&mut self.tokens, tokens);
        let at = std::mem::replace(&mut self.at, at);
        self.depth += 1;
        if at == 0 && self.at == 0 {
            self.list(when, &[]);
        } else {
            self.command(when);
        }
        self.depth -= 1;
        self.tokens = tokens;
        self.at = at;
    }

    fn call(&mut self, tokens: Rc<[Token]>, at: usize, words: &[Rc<str>], when: When) {
        let mut around = Vec::new();
        for number in 1..=MOST_ARGUMENTS {
            let name: Rc<str> = number.to_string().into();
            let value = words.get(number - 1).map(|word| self.plain(word, when));
            let value = Variable::done(value.unwrap_or_default());
            let known = self.all.variables.insert(name.clone(), value);
            around.push((name, known.unwrap_or_default()));
        }
        if self.depth < MAX_DEPTH {
            let tokens = std::mem::replace(&mut self.tokens, tokens);
            let at = std::mem::replace(&mut self.at, at);
            self.depth += 1;
            self.command(when);
            self.depth -= 1;
            self.tokens = tokens;
            self.at = at;
        }
        self.all.variables.extend(around);
    }

    /// A file of the project, from what a command gives.
    fn file(&mut self, word: &str, when: When) -> Option<String> {
        let text = self.plain(word, when).always()?;
        let (_, folder) = self.folders.first()?;
        let path = self.all.path_from(folder.as_deref()?, &text)?;
        self.all.files.has(&path).then_some(path)
    }

    fn assign(&mut self, word: &str, when: When, is_exported: bool) {
        let Some((name, value, is_added)) = assigned(word) else {
            // `export CC`
            if is_exported && word.chars().all(is_letter) {
                self.all.export(&word.into(), when);
            }
            return;
        };
        let value = self.make_text(&unquoted(value));
        let how = if is_added {
            Assign::Append
        } else {
            Assign::Now
        };
        let name: Rc<str> = name.into();
        self.all.assign(&name, how, &value, when, false);
        if is_exported {
            self.all.export(&name, when);
        }
    }

    /// `[ "$A" = b ]`, without the first word.
    fn test(&mut self, words: &[Rc<str>], when: When) -> When {
        let words = match words {
            [words @ .., last] if matches!(&**last, "]" | "]]") => words,
            _ => words,
        };
        if let Some(at) = words.iter().position(|word| &**word == "-o") {
            let (one, other) = (
                self.test(&words[..at], when),
                self.test(&words[at + 1..], when),
            );
            return self.all.conditions.or(one, other);
        }
        if let Some(at) = words
            .iter()
            .position(|word| &**word == "-a")
            .filter(|&at| at > 0)
        {
            let (one, other) = (
                self.test(&words[..at], when),
                self.test(&words[at + 1..], when),
            );
            return self.all.conditions.and(one, other);
        }
        let plain: Vec<&str> = words.iter().map(|word| &**word).collect();
        match plain[..] {
            ["!", ..] => {
                let found = self.test(&words[1..], when);
                self.all.conditions.not(found)
            }
            [one, equal @ ("=" | "==" | "!="), other] => {
                let is_same = match other.contains(['*', '?']) && !other.starts_with(['"', '\'']) {
                    true => {
                        let value = self.plain(one, when);
                        self.is_like(&value, other, when)
                    }
                    false => {
                        // `[ "x$A" = "x" ]`
                        let (one, other) = (self.plain(one, when), self.plain(other, when));
                        self.all.are_equal(&one, &other, when)
                    }
                };
                match equal {
                    "!=" => self.all.conditions.not(is_same),
                    _ => is_same,
                }
            }
            ["-z", one] => {
                let is_filled = self.plain(one, when).is_filled(self.all.conditions);
                self.all.conditions.not(is_filled)
            }
            ["-n", one] | [one] => self.plain(one, when).is_filled(self.all.conditions),
            // `[ -f Makefile ]`: a file of the project is there.
            ["-f" | "-e" | "-r" | "-x" | "-d", one] if self.is_there(one, when) => When::ALWAYS,
            // `[ $? -ne 0 ]`
            [one, compared, other]
                if let Some(is_true) = self.compares(one, compared, other, when) =>
            {
                match is_true {
                    true => When::ALWAYS,
                    false => When::NEVER,
                }
            }
            _ => {
                let text = self.text(&plain.join(" "), when);
                let shown = text.describe(self.all.conditions);
                self.other(format!("[ {shown} ]"))
            }
        }
    }

    /// `None` when they are not two numbers.
    fn compares(&mut self, one: &str, compared: &str, other: &str, when: When) -> Option<bool> {
        let mut number = |word| self.plain(word, when).always()?.trim().parse::<i64>().ok();
        let (one, other) = (number(one)?, number(other)?);
        Some(match compared {
            "-eq" => one == other,
            "-ne" => one != other,
            "-lt" => one < other,
            "-le" => one <= other,
            "-gt" => one > other,
            "-ge" => one >= other,
            _ => return None,
        })
    }

    fn is_there(&mut self, word: &str, when: When) -> bool {
        let text = self.plain(word, when).always();
        let folder = self.folders.first().and_then(|(_, folder)| folder.clone());
        let path = text.zip(folder);
        let path = path.and_then(|(text, folder)| self.all.path_from(&folder, &text));
        path.is_some_and(|path| self.all.files.has(&path) || self.all.files.has_folder(&path))
    }

    /// The text of a word, with its quotes.
    fn text(&mut self, word: &str, when: When) -> Text {
        let text = self.make_text(word);
        self.all.expand(&Template::read(&text), when)
    }

    /// Without its quotes.
    fn plain(&mut self, word: &str, when: When) -> Text {
        self.text(&unquoted(word), when)
    }

    /// The same text for Make: `${A:-b}` is `$(or $(A),b)`.
    fn make_text(&self, word: &str) -> String {
        let mut out = String::with_capacity(word.len() + 8);
        let mut rest = word;
        let mut is_single = false;
        while let Some(letter) = rest.chars().next() {
            rest = &rest[letter.len_utf8()..];
            match letter {
                '\'' => {
                    is_single = !is_single;
                    out.push(letter);
                }
                '$' if is_single => out += "$$",
                '\\' if rest.starts_with('$') => {
                    out += "$$";
                    rest = &rest[1..];
                }
                '`' if !is_single => {
                    let end = rest.find('`').unwrap_or(rest.len());
                    out += &self.result_of(&rest[..end]);
                    rest = rest.get(end + 1..).unwrap_or_default();
                }
                '$' => rest = self.variable(rest, &mut out),
                _ => out.push(letter),
            }
        }
        out
    }

    /// Writes what follows a `$`, and gives the rest.
    fn variable<'t>(&self, rest: &'t str, out: &mut String) -> &'t str {
        if let Some(inside) = rest.strip_prefix('(') {
            let end = closing(inside, '(', ')');
            // `$((A + 1))`
            match inside.starts_with('(') {
                true => *out += "$(shell expr)",
                false => *out += &self.result_of(&inside[..end]),
            }
            return inside.get(end + 1..).unwrap_or_default();
        }
        if let Some(inside) = rest.strip_prefix('{') {
            let end = closing(inside, '{', '}');
            *out += &self.expression(&inside[..end]);
            return inside.get(end + 1..).unwrap_or_default();
        }
        let first = rest.chars().next().unwrap_or(' ');
        if first == '0' {
            *out += &self.own_path();
            return &rest[1..];
        }
        if first.is_ascii_digit() {
            *out += &format!("$({first})");
            return &rest[1..];
        }
        // The last command succeeded.
        if first == '?' {
            out.push('0');
            return &rest[1..];
        }
        // `$@`, `$#`...
        if "@*#?$!-".contains(first) {
            return &rest[1..];
        }
        let end = rest.find(|one| !is_letter(one)).unwrap_or(rest.len());
        match &rest[..end] {
            "" => *out += "$$",
            "PWD" => *out += &self.result_of("pwd"),
            name => *out += &format!("$({name})"),
        }
        &rest[end..]
    }

    /// `A:-b`, from `${A:-b}`
    fn expression(&self, inside: &str) -> String {
        let end = inside.find(|one| !is_letter(one)).unwrap_or(inside.len());
        let (name, rest) = inside.split_at(end);
        let value = match name {
            "PWD" => self.result_of("pwd"),
            "0" | "BASH_SOURCE" if rest == "%/*" => return self.result_of("dirname $0"),
            "0" | "BASH_SOURCE" => return self.own_path(),
            _ => format!("$({name})"),
        };
        let other = |start: &str| {
            rest.strip_prefix(start)
                .map(|other| self.make_text(&unquoted(other)))
        };
        if rest.is_empty() {
            return value;
        }
        if let Some(other) = other(":-")
            .or_else(|| other("-"))
            .or_else(|| other(":="))
            .or_else(|| other("="))
        {
            return format!("$(or {value},{other})");
        }
        if let Some(other) = other(":+").or_else(|| other("+")) {
            return format!("$(if {value},{other})");
        }
        if rest.starts_with(":?") || rest.starts_with('?') {
            return value;
        }
        // `${A%.c}`: only the shell knows.
        format!(
            "$(shell echo ${{{}}})",
            inside.replace(['$', '(', ')', '`'], "")
        )
    }

    fn own_path(&self) -> String {
        let folder = self.all.absolute(&self.all.folder);
        let own = super::relative(&self.all.folder, &self.path);
        format!("{folder}/{own}").replace('$', "$$")
    }

    /// `$(command)`
    fn result_of(&self, command: &str) -> String {
        // `${0%/*}` is the same as `$(dirname $0)`.
        let is_folder = command.contains("${0%/*}");
        let is_own = is_folder || command.contains("$0") || command.contains("BASH_SOURCE");
        let words: Vec<&str> = command.split_whitespace().collect();
        // `$(dirname "$0")`, `$(cd "$(dirname "$0")" && pwd)`
        if is_own && (is_folder || command.contains("dirname")) {
            let folder = self.path.rsplit_once('/').map_or("", |(folder, _)| folder);
            // `$(dirname "$0")/..` stays outside.
            let is_inside = command.contains("/..");
            let folder = match is_inside {
                true => folder.rsplit_once('/').map_or("", |(folder, _)| folder),
                false => folder,
            };
            return self.all.absolute(folder);
        }
        if matches!(words[..], ["pwd", ..]) {
            // After a `cd` that is known.
            return match &self.folders[..] {
                [(_, Some(folder))] => self.all.absolute(folder),
                _ => "$(shell pwd)".into(),
            };
        }
        let command = self.make_text(command);
        match closing(&command, '(', ')') == command.len() {
            true => format!("$(shell {command})"),
            false => "$(shell a command)".into(),
        }
    }
}

/// Whether the result of a command is usually what an `if` asks.
fn is_question(command: &str) -> bool {
    matches!(
        command,
        "command"
            | "which"
            | "type"
            | "grep"
            | "egrep"
            | "fgrep"
            | "diff"
            | "cmp"
            | "id"
            | "test"
            | "expr"
            | "pkg-config"
            | "git"
    )
}

fn is_letter(one: char) -> bool {
    one.is_ascii_alphanumeric() || one == '_'
}

/// `A` and `b` for `A=b`, and whether it is `A+=b`.
fn assigned(word: &str) -> Option<(&str, &str, bool)> {
    let (name, value) = word.split_once('=')?;
    let (name, is_added) = match name.strip_suffix('+') {
        Some(name) => (name, true),
        None => (name, false),
    };
    let is_name = !name.is_empty()
        && name.chars().all(is_letter)
        && !name.starts_with(|one: char| one.is_ascii_digit());
    is_name.then_some((name, value, is_added))
}

/// Where the sign that closes a text is. All of it when it is missing.
fn closing(text: &str, open: char, close: char) -> usize {
    let mut depth = 0;
    let mut quote = None;
    let mut is_escaped = false;
    for (at, letter) in text.char_indices() {
        if std::mem::take(&mut is_escaped) {
            continue;
        }
        match letter {
            '\\' => is_escaped = true,
            '\'' if quote.is_none() => quote = Some('\''),
            '\'' if quote == Some('\'') => quote = None,
            _ if quote.is_some() => {}
            _ if letter == open => depth += 1,
            _ if letter == close && depth == 0 => return at,
            _ if letter == close => depth -= 1,
            _ => {}
        }
    }
    text.len()
}

/// Without the quotes that are not inside a `$(...)`. What `'...'` protects stays as it is.
fn unquoted(word: &str) -> String {
    let mut out = String::with_capacity(word.len());
    let mut rest = word;
    while let Some(letter) = rest.chars().next() {
        if letter == '\'' {
            let inside = &rest[1..];
            let end = inside.find('\'').unwrap_or(inside.len());
            out += &inside[..end].replace('$', "\\$");
            rest = inside.get(end + 1..).unwrap_or_default();
            continue;
        }
        if rest.starts_with("$(") || rest.starts_with("${") {
            let (open, close) = if rest.starts_with("$(") {
                ('(', ')')
            } else {
                ('{', '}')
            };
            let end = (closing(&rest[2..], open, close) + 3).min(rest.len());
            out += &rest[..end];
            rest = &rest[end..];
            continue;
        }
        if letter != '"' {
            out.push(letter);
        }
        rest = &rest[letter.len_utf8()..];
    }
    out
}

/// Cuts a script. The comments and the texts of `<<END` are left out.
fn tokens(text: &str) -> Vec<Token> {
    let mut found: Vec<Token> = Vec::new();
    let mut line = 1;
    let mut rest = text;
    // The ends of the texts that start on the next line.
    let mut texts: Vec<String> = Vec::new();
    while let Some(letter) = rest.chars().next() {
        let mut sign = |kind: &'static str, rest: &mut &str, length: usize| {
            found.push(Token {
                kind: Kind::Sign(kind),
                line,
            });
            *rest = &rest[length..];
        };
        match letter {
            '\n' => {
                sign(";", &mut rest, 1);
                line += 1;
                for end in texts.drain(..) {
                    while !rest.is_empty() {
                        let (one, after) = rest.split_once('\n').unwrap_or((rest, ""));
                        rest = after;
                        line += 1;
                        if one.trim_start_matches('\t') == end {
                            break;
                        }
                    }
                }
            }
            ' ' | '\t' | '\r' => rest = &rest[1..],
            '\\' if rest[1..].starts_with('\n') => {
                line += 1;
                rest = &rest[2..];
            }
            '#' => rest = &rest[rest.find('\n').unwrap_or(rest.len())..],
            ';' if rest.starts_with(";;") => sign(";;", &mut rest, 2),
            ';' => sign(";", &mut rest, 1),
            '&' if rest.starts_with("&&") => sign("&&", &mut rest, 2),
            '&' if rest.starts_with("&>") => rest = &rest[1..],
            '&' => sign(";", &mut rest, 1),
            '|' if rest.starts_with("||") => sign("||", &mut rest, 2),
            '|' => sign("|", &mut rest, 1),
            '(' => sign("(", &mut rest, 1),
            ')' => sign(")", &mut rest, 1),
            '<' if rest.starts_with("<<") && !rest.starts_with("<<<") => {
                let after = rest[2..].trim_start_matches('-').trim_start_matches(' ');
                let end = after.find(|one: char| one.is_whitespace() || ";|&)".contains(one));
                let (end, after) = after.split_at(end.unwrap_or(after.len()));
                texts.push(end.replace(['"', '\'', '\\'], ""));
                rest = after;
            }
            '<' | '>' => {
                let end = rest.find(|one| !"<>&|".contains(one)).unwrap_or(rest.len());
                // `>&2`, or `> file`
                let is_number = rest[..end].ends_with('&');
                sign(">", &mut rest, end);
                if is_number {
                    found.pop();
                    rest = rest.trim_start_matches(|one: char| one.is_ascii_digit() || one == '-');
                }
            }
            _ => {
                let end = end_of_word(rest);
                let word = &rest[..end];
                rest = &rest[end..];
                // `2>file`
                let is_number = word.bytes().all(|byte| byte.is_ascii_digit());
                if !(is_number && rest.starts_with(['<', '>'])) {
                    found.push(Token {
                        kind: Kind::Word(word.replace("\\\n", "").into()),
                        line,
                    });
                }
                line += word.matches('\n').count();
            }
        }
    }
    found
}

fn end_of_word(text: &str) -> usize {
    let mut at = 0;
    while let Some(letter) = text[at..].chars().next() {
        let rest = &text[at..];
        at += match letter {
            '\\' => 1 + rest[1..].chars().next().map_or(0, char::len_utf8),
            '\'' => rest[1..].find('\'').map_or(rest.len(), |end| end + 2),
            '"' => end_of_quoted(rest),
            '`' => rest[1..].find('`').map_or(rest.len(), |end| end + 2),
            '$' if rest.starts_with("$(") => (closing(&rest[2..], '(', ')') + 3).min(rest.len()),
            '$' if rest.starts_with("${") => (closing(&rest[2..], '{', '}') + 3).min(rest.len()),
            _ if letter.is_whitespace() || ";&|()<>".contains(letter) => break,
            _ => letter.len_utf8(),
        };
    }
    at
}

/// After the second `"`.
fn end_of_quoted(text: &str) -> usize {
    let mut at = 1;
    while let Some(letter) = text[at..].chars().next() {
        let rest = &text[at..];
        at += match letter {
            '"' => return at + 1,
            '\\' => 1 + rest[1..].chars().next().map_or(0, char::len_utf8),
            '$' if rest.starts_with("$(") => (closing(&rest[2..], '(', ')') + 3).min(rest.len()),
            '$' if rest.starts_with("${") => (closing(&rest[2..], '{', '}') + 3).min(rest.len()),
            _ => letter.len_utf8(),
        };
    }
    text.len()
}
