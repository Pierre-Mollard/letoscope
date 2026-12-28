//! An option that is always on, or always off: Kconfig, the Makefiles and the files of values don't need it any more.

use std::ops::Range;

use super::{is_kconfig, is_makefile, options_in};

/// What changes in a file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SettledOption {
    /// In order.
    pub edits: Vec<(Range<usize>, String)>,
    /// The places that still need somebody, and why.
    pub left: Vec<(usize, String)>,
}

/// An option without `CONFIG_`, and the value that it has everywhere from now on.
#[derive(Clone, Copy)]
struct Settling<'o> {
    name: &'o str,
    is_on: bool,
}

/// What an expression of Kconfig is, once the option is known.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Value {
    Yes,
    No,
    /// What is left, how strongly it holds together, and whether it is another text.
    Text(String, Level, bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Level {
    Any,
    All,
    One,
}

fn is_letter(one: char) -> bool {
    one.is_ascii_alphanumeric() || one == '_'
}

/// The words of an expression, with their offsets. A text between quotes is one.
fn words(text: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(first) = text[at..].chars().next() {
        let rest = &text[at..];
        let length = if first.is_whitespace() || first == '\\' {
            at += first.len_utf8();
            continue;
        } else if first == '"' || first == '\'' {
            rest[1..].find(first).map_or(rest.len(), |end| end + 2)
        } else if is_letter(first) || first == '$' {
            rest.find(|one: char| {
                !is_letter(one) && !"$().-".contains(one) || one == ')' && !rest.starts_with('$')
            })
            .unwrap_or(rest.len())
        } else if ["&&", "||", "!=", "<=", ">="]
            .iter()
            .any(|sign| rest.starts_with(sign))
        {
            2
        } else {
            first.len_utf8()
        };
        found.push(at..at + length);
        at += length;
    }
    found
}

/// An expression that is being read.
struct Reader<'t> {
    text: &'t str,
    words: Vec<Range<usize>>,
    at: usize,
    option: Settling<'t>,
}

impl<'t> Reader<'t> {
    fn next(&self) -> &'t str {
        self.words
            .get(self.at)
            .map_or("", |word| &self.text[word.clone()])
    }

    /// `None` when it isn't understood.
    fn read(text: &'t str, option: Settling<'t>) -> Option<Value> {
        let mut reader = Self {
            text,
            words: words(text),
            at: 0,
            option,
        };
        let found = reader.parts("||", Level::Any)?;
        (reader.at == reader.words.len()).then_some(found)
    }

    fn parts(&mut self, sign: &str, level: Level) -> Option<Value> {
        let (enough, nothing) = match level {
            Level::Any => (Value::Yes, Value::No),
            _ => (Value::No, Value::Yes),
        };
        let mut rest = Vec::new();
        let (mut count, mut is_enough) = (0, false);
        loop {
            count += 1;
            let part = match level {
                Level::Any => self.parts("&&", Level::All),
                _ => self.one(),
            };
            match part? {
                Value::Text(text, own, is_changed) => rest.push((text, own, is_changed)),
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
            [(text, own, is_changed)] => Value::Text(text.clone(), *own, *is_changed || count > 1),
            _ => {
                let is_changed = rest.len() < count || rest.iter().any(|one| one.2);
                let parts = rest.iter().map(|(text, own, _)| inside(text, *own, level));
                let parts: Vec<String> = parts.collect();
                Value::Text(parts.join(&format!(" {sign} ")), level, is_changed)
            }
        })
    }

    fn one(&mut self) -> Option<Value> {
        let first = self.at;
        match self.next() {
            "!" => {
                self.at += 1;
                Some(match self.one()? {
                    Value::Yes => Value::No,
                    Value::No => Value::Yes,
                    Value::Text(text, level, is_changed) => Value::Text(
                        format!("!{}", inside(&text, level, Level::One)),
                        Level::One,
                        is_changed,
                    ),
                })
            }
            "(" => {
                self.at += 1;
                let value = self.parts("||", Level::Any)?;
                if self.next() != ")" {
                    return None;
                }
                self.at += 1;
                Some(match value {
                    Value::Text(text, _, false) => {
                        Value::Text(format!("({text})"), Level::One, false)
                    }
                    other => other,
                })
            }
            "" | ")" | "&&" | "||" => None,
            own => {
                self.at += 1;
                let sign = self.next();
                if !matches!(sign, "=" | "!=" | "<" | ">" | "<=" | ">=") {
                    return Some(match (own == self.option.name, self.option.is_on) {
                        (true, true) => Value::Yes,
                        (true, false) => Value::No,
                        _ => Value::Text(own.to_owned(), Level::One, false),
                    });
                }
                self.at += 1;
                let other = self.next();
                if other.is_empty() {
                    return None;
                }
                self.at += 1;
                let text = &self.text[self.words[first].start..self.words[self.at - 1].end];
                let value = match (own == self.option.name, other == self.option.name) {
                    (false, false) => return Some(Value::Text(text.to_owned(), Level::One, false)),
                    (true, _) => other,
                    _ => own,
                };
                let value = value.trim_matches(['"', '\'']);
                let is_same = match value {
                    "y" => self.option.is_on,
                    "n" => !self.option.is_on,
                    "m" => false,
                    _ => return None,
                };
                match sign {
                    "=" => Some(if is_same { Value::Yes } else { Value::No }),
                    "!=" => Some(if is_same { Value::No } else { Value::Yes }),
                    _ => None,
                }
            }
        }
    }
}

fn inside(text: &str, own: Level, level: Level) -> String {
    match own < level {
        true => format!("({text})"),
        false => text.to_owned(),
    }
}

/// A line, with those that follow a `\`.
struct Line<'t> {
    range: Range<usize>,
    text: &'t str,
}

fn lines(text: &str) -> Vec<Line<'_>> {
    let mut found: Vec<Line> = Vec::new();
    let mut start = 0;
    let mut end = 0;
    for part in text.split_inclusive('\n') {
        end += part.len();
        if part.trim_end_matches(['\n', '\r']).ends_with('\\') {
            continue;
        }
        found.push(Line {
            range: start..end,
            text: &text[start..end],
        });
        start = end;
    }
    if start < text.len() {
        found.push(Line {
            range: start..text.len(),
            text: &text[start..],
        });
    }
    found
}

impl Line<'_> {
    fn indent(&self) -> usize {
        self.text.len() - self.text.trim_start().len()
    }

    fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
    }
}

/// Whether the name is there, as a whole word.
fn has_word(text: &str, name: &str) -> bool {
    text.match_indices(name).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + name.len()..].chars().next();
        !before.is_some_and(is_letter) && !after.is_some_and(is_letter)
    })
}

/// Settles an option, without `CONFIG_` in its name, in a file that isn't C.
pub fn settle_option(path: &str, text: &str, name: &str, is_on: bool) -> SettledOption {
    let option = Settling { name, is_on };
    let mut out = SettledOption::default();
    if !text.contains(name) {
        return out;
    }
    if is_kconfig(path) {
        in_kconfig(text, option, &mut out);
    } else if is_makefile(path) {
        in_makefile(text, option, &mut out);
    } else {
        in_values(text, option, &mut out);
        return out;
    }
    out.edits.sort_by_key(|(range, _)| (range.start, range.end));
    // What nothing above knows.
    for one in options_in(path, text) {
        let at = one.word.start;
        let is_done = out.edits.iter().any(|(range, _)| range.contains(&at));
        let is_said = |out: &SettledOption| {
            out.left
                .iter()
                .any(|(left, _)| line_of(text, *left) == line_of(text, at))
        };
        if *one.name == *name && !is_done && !is_said(&out) {
            out.left.push((at, "it is still there".into()));
        }
    }
    out.left.sort();
    out
}

fn line_of(text: &str, at: usize) -> usize {
    text[..at].matches('\n').count()
}

/// `CONFIG_X=y` and `# CONFIG_X is not set`.
fn in_values(text: &str, option: Settling, out: &mut SettledOption) {
    let name = option.name;
    for line in lines(text) {
        let own = line.text.trim_end();
        let rest = own
            .strip_prefix("CONFIG_")
            .and_then(|rest| rest.strip_prefix(name));
        let is_value = rest.is_some_and(|rest| rest.starts_with('='));
        if is_value
            || own
                .strip_prefix("# CONFIG_")
                .and_then(|rest| rest.strip_prefix(name))
                == Some(" is not set")
        {
            out.edits.push((line.range, String::new()));
        }
    }
}

/// The words that start something in Kconfig, and end what is before.
const STARTS: [&str; 13] = [
    "config",
    "menuconfig",
    "choice",
    "endchoice",
    "comment",
    "menu",
    "endmenu",
    "if",
    "endif",
    "source",
    "rsource",
    "osource",
    "mainmenu",
];

fn in_kconfig(text: &str, option: Settling, out: &mut SettledOption) {
    let lines = lines(text);
    let mut at = 0;
    // The names of the options that are never there, and the `if`s that are open: whether each `endif` goes away.
    let mut open: Vec<bool> = Vec::new();
    let mut choices = 0;
    let mut own = String::new();
    while let Some(line) = lines.get(at) {
        let trimmed = line.text.trim();
        let word = trimmed
            .split(|one: char| one.is_whitespace() || one == '(')
            .next()
            .unwrap_or_default();
        let rest = trimmed[word.len()..].trim();
        at += 1;
        match word {
            "help" | "---help---" => {
                at = after_help(&lines, at);
                continue;
            }
            "config" | "menuconfig" => {
                own = rest.to_owned();
                if rest != option.name {
                    continue;
                }
                if choices > 0 {
                    out.left.push((
                        line.range.start,
                        "it is in a choice: the others depend on it".into(),
                    ));
                }
                // Until something else starts.
                let mut end = at;
                let mut last = at;
                while let Some(next) = lines.get(end) {
                    let word = next.text.split_whitespace().next().unwrap_or_default();
                    if STARTS.contains(&word) {
                        break;
                    }
                    end += 1;
                    if matches!(word, "help" | "---help---") {
                        end = after_help(&lines, end);
                    }
                    // A comment is about what comes next.
                    if !next.is_empty() && !word.starts_with('#') {
                        last = end;
                    }
                }
                while last < end && lines[last].is_empty() {
                    last += 1;
                }
                out.edits
                    .push((line.range.start..lines[last - 1].range.end, String::new()));
                at = last;
            }
            "choice" => choices += 1,
            "endchoice" => choices = usize::saturating_sub(choices, 1),
            "if" => {
                let value = expression(line, rest, option, out);
                let is_gone = value == Some(Value::Yes);
                open.push(is_gone);
                match value {
                    Some(Value::Yes) => out.edits.push((line.range.clone(), String::new())),
                    Some(Value::No) => {
                        out.left.push((
                            line.range.start,
                            "everything until its `endif` is never there any more".into(),
                        ));
                    }
                    _ => {}
                }
            }
            "endif" => {
                if open.pop() == Some(true) {
                    out.edits.push((line.range.clone(), String::new()));
                }
            }
            "depends" => {
                let rest = rest.strip_prefix("on").unwrap_or(rest).trim();
                match expression(line, rest, option, out) {
                    Some(Value::Yes) => out.edits.push((line.range.clone(), String::new())),
                    Some(Value::No) => {
                        let of = if own.is_empty() {
                            "this".to_owned()
                        } else {
                            format!("`{own}`")
                        };
                        out.left
                            .push((line.range.start, format!("{of} can never be on any more")));
                    }
                    _ => {}
                }
            }
            "select" | "imply" if rest.split_whitespace().next() == Some(option.name) => {
                out.edits.push((line.range.clone(), String::new()));
            }
            _ if !word.starts_with('#') && !word.is_empty() => {
                attribute(line, word, rest, option, out)
            }
            _ => {}
        }
    }
}

/// The text of a help is more to the right than what comes after.
fn after_help(lines: &[Line], mut at: usize) -> usize {
    while lines.get(at).is_some_and(Line::is_empty) {
        at += 1;
    }
    let indent = lines.get(at).map_or(0, Line::indent);
    if indent == 0 {
        return at;
    }
    while lines
        .get(at)
        .is_some_and(|line| line.is_empty() || line.indent() >= indent)
    {
        at += 1;
    }
    // The empty lines are before what comes next.
    while at > 0 && lines[at - 1].is_empty() {
        at -= 1;
    }
    at
}

/// Makes the expression of a line simpler. When nothing is left of it, the caller knows what to do.
fn expression(line: &Line, part: &str, option: Settling, out: &mut SettledOption) -> Option<Value> {
    if !has_word(part, option.name) {
        return None;
    }
    let start = line.range.start + (part.as_ptr() as usize - line.text.as_ptr() as usize);
    let value = Reader::read(part, option);
    match &value {
        Some(Value::Text(text, _, true)) => {
            out.edits.push((start..start + part.len(), text.clone()))
        }
        None => out.left.push((start, "this isn't clear".into())),
        _ => {}
    }
    value
}

/// Where the `if` of `default y if A` is, outside of the quotes.
fn split_if(text: &str) -> Option<(&str, &str)> {
    let words = words(text);
    let word = words.iter().find(|word| &text[(*word).clone()] == "if")?;
    Some((text[..word.start].trim_end(), text[word.end..].trim()))
}

/// `default y if A`, `select B if A`, `bool "Text" if A`, `range 1 2 if A`.
fn attribute(line: &Line, word: &str, rest: &str, option: Settling, out: &mut SettledOption) {
    let (value, test) = split_if(rest).map_or((rest, None), |(value, test)| (value, Some(test)));
    let is_value = matches!(word, "default" | "def_bool" | "def_tristate");
    match test.and_then(|test| expression(line, test, option, out)) {
        Some(Value::Yes) => {
            // Without its ` if A`.
            let start = line.range.start
                + (value.as_ptr() as usize - line.text.as_ptr() as usize)
                + value.len();
            let end = line.range.start + line.text.trim_end().len();
            if word == "visible" {
                out.edits.push((line.range.clone(), String::new()));
                return;
            }
            out.edits.push((start..end, String::new()));
        }
        Some(Value::No) if is_value || matches!(word, "select" | "imply" | "range") => {
            out.edits.push((line.range.clone(), String::new()));
            return;
        }
        Some(Value::No) => {
            out.left
                .push((line.range.start, "this is never shown any more".into()));
            return;
        }
        _ => {}
    }
    if is_value {
        let start = line.range.start + (value.as_ptr() as usize - line.text.as_ptr() as usize);
        match expression(line, value, option, out) {
            Some(Value::Yes) => out.edits.push((start..start + value.len(), "y".into())),
            Some(Value::No) => out.edits.push((start..start + value.len(), "n".into())),
            _ => {}
        }
    }
}

/// A branch of an `ifeq` of a Makefile.
struct Branch {
    line: usize,
    /// `None` when it doesn't depend on the option, or isn't clear.
    is_true: Option<bool>,
    is_else: bool,
}

fn in_makefile(text: &str, option: Settling, out: &mut SettledOption) {
    let macro_name = format!("CONFIG_{}", option.name);
    let used = [format!("$({macro_name})"), format!("${{{macro_name}}}")];
    let lines = lines(text);
    let mut open: Vec<Vec<Branch>> = Vec::new();
    let mut gone: Vec<Range<usize>> = Vec::new();
    for (number, line) in lines.iter().enumerate() {
        let trimmed = line.text.trim();
        let is_else = trimmed == "else"
            || trimmed.starts_with("else ")
            || trimmed.starts_with("else\t")
            || trimmed.starts_with("else#");
        let test = trimmed
            .strip_prefix("else")
            .filter(|_| is_else)
            .unwrap_or(trimmed)
            .trim();
        let is_test = ["ifeq", "ifneq", "ifdef", "ifndef"].iter().any(|word| {
            test.strip_prefix(word)
                .is_some_and(|rest| rest.starts_with([' ', '\t', '(']))
        });
        if is_test || is_else {
            let is_true = if is_test {
                value_of(test, &macro_name, &used, option.is_on)
            } else {
                None
            };
            if is_test && is_true.is_none() && has_word(test, &macro_name) {
                out.left
                    .push((line.range.start, "this test isn't clear".into()));
            }
            let branch = Branch {
                line: number,
                is_true,
                is_else,
            };
            match (is_else, open.last_mut()) {
                (true, Some(own)) => own.push(branch),
                (true, None) => {}
                (false, _) => open.push(vec![branch]),
            }
            continue;
        }
        if trimmed == "endif"
            || trimmed.starts_with("endif ")
            || trimmed.starts_with("endif#")
            || trimmed.starts_with("endif\t")
        {
            if let Some(branches) = open.pop() {
                settle_group(&lines, &branches, number, &mut gone, out);
            }
            continue;
        }
        if trimmed.starts_with('#') {
            continue;
        }
        // `obj-$(CONFIG_X) += a.o`
        let sign = line.text.find('=').unwrap_or(0);
        let left = &line.text[..sign];
        for used in &used {
            let Some(at) = left.find(&**used) else {
                continue;
            };
            let start = line.range.start + at;
            match option.is_on {
                true => out.edits.push((start..start + used.len(), "y".into())),
                false => gone.push(line.range.clone()),
            }
        }
    }
    // What is inside something that goes away goes with it.
    gone.sort_by_key(|range| (range.start, std::cmp::Reverse(range.end)));
    let mut whole: Vec<Range<usize>> = Vec::new();
    for range in gone {
        match whole.last_mut() {
            Some(last) if range.start < last.end => last.end = last.end.max(range.end),
            _ => whole.push(range),
        }
    }
    let is_gone = |at: usize| whole.iter().any(|range| range.contains(&at));
    out.edits.retain(|(range, _)| !is_gone(range.start));
    out.left.retain(|(at, _)| !is_gone(*at));
    out.edits
        .extend(whole.into_iter().map(|range| (range, String::new())));
}

/// `ifeq ($(CONFIG_X),y)`, when nothing else is in it.
fn value_of(test: &str, name: &str, used: &[String; 2], is_on: bool) -> Option<bool> {
    let test = test.split('#').next().unwrap_or_default().trim();
    let (word, rest) = test.split_at(test.find([' ', '\t', '('])?);
    let rest = rest.trim();
    if let "ifdef" | "ifndef" = word {
        return (rest == name).then_some((word == "ifdef") == is_on);
    }
    let sides = match rest
        .strip_prefix('(')
        .and_then(|rest| rest.strip_suffix(')'))
    {
        Some(inside) => inside.split_once(',')?,
        None => rest.split_once(char::is_whitespace)?,
    };
    let value = |side: &str| {
        let side = side.trim().trim_matches(['"', '\'']);
        let is_it = used.iter().any(|used| side == *used);
        let known = if is_it {
            if is_on { "y" } else { "" }
        } else {
            side
        };
        (is_it, known.to_owned())
    };
    let (one, other) = (value(sides.0), value(sides.1));
    let is_clear = (one.0 || other.0) && !one.1.contains('$') && !other.1.contains('$');
    is_clear.then_some((one.1 == other.1) == (word == "ifeq"))
}

fn settle_group(
    lines: &[Line],
    branches: &[Branch],
    end: usize,
    gone: &mut Vec<Range<usize>>,
    out: &mut SettledOption,
) {
    if branches.iter().all(|branch| branch.is_true.is_none()) {
        return;
    }
    let (mut has_other, mut is_over) = (false, false);
    for (number, branch) in branches.iter().enumerate() {
        let next = branches.get(number + 1).map_or(end, |next| next.line);
        let line = &lines[branch.line];
        let whole = line.range.start..lines[next].range.start;
        let is_last = branch.is_else && branch.is_true.is_none() && line.text.trim() == "else";
        if is_over || branch.is_true == Some(false) {
            gone.push(whole);
        } else if branch.is_true == Some(true) || is_last {
            if !has_other {
                gone.push(line.range.clone());
            } else if !is_last {
                let start = line.range.start + line.indent();
                out.edits
                    .push((start..start + line.text.trim().len(), "else".into()));
            }
            is_over = true;
        } else {
            // `else ifeq` is now the first one.
            if !has_other && branch.is_else {
                let start = line.range.start + line.indent();
                let test = line.text.trim()["else".len()..].trim();
                out.edits
                    .push((start..start + line.text.trim().len(), test.to_owned()));
            }
            has_other = true;
        }
    }
    if !has_other {
        gone.push(lines[end].range.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settled(path: &str, text: &str, is_on: bool) -> (String, Vec<String>) {
        let found = settle_option(path, text, "OLD", is_on);
        let mut out = text.to_owned();
        for (range, new) in found.edits.iter().rev() {
            out.replace_range(range.clone(), new);
        }
        let left = found.left.iter();
        let left = left.map(|(at, why)| format!("{}: {why}", line_of(text, *at) + 1));
        (out, left.collect())
    }

    #[track_caller]
    fn check(path: &str, text: &str, on: &str, off: (&str, &[&str])) {
        assert_eq!(settled(path, text, true), (on.to_owned(), Vec::new()), "on");
        let left = off.1.iter().map(|one| one.to_string()).collect();
        assert_eq!(settled(path, text, false), (off.0.to_owned(), left), "off");
    }

    #[test]
    fn kconfig() {
        let text = "config A
\tbool \"A if OLD\"
\tdepends on OLD && (B || C)
\tselect OLD
\tdefault y if OLD
\tdefault m

config OLD
\tbool \"Old\"
\tdefault y
\thelp
\t  It is OLD.

\t  If unsure, say N.

# About B.
config B
\tdef_bool OLD || C
\tselect D if !OLD
\trange 1 2 if OLD=y && E
\thelp
\t  Needs OLD.
";
        let on = "config A
\tbool \"A if OLD\"
\tdepends on (B || C)
\tdefault y
\tdefault m

# About B.
config B
\tdef_bool y
\trange 1 2 if E
\thelp
\t  Needs OLD.
";
        let off = "config A
\tbool \"A if OLD\"
\tdepends on OLD && (B || C)
\tdefault m

# About B.
config B
\tdef_bool C
\tselect D
\thelp
\t  Needs OLD.
";
        check(
            "Kconfig",
            text,
            on,
            (off, &["3: `A` can never be on any more"]),
        );
    }

    #[test]
    fn blocks_of_kconfig() {
        let text = "if OLD\nconfig A\n\tbool\nif B\nconfig C\n\tbool\nendif # B\nendif\nif OLD || D\nendif\n";
        let on = "config A\n\tbool\nif B\nconfig C\n\tbool\nendif # B\n";
        let off =
            "if OLD\nconfig A\n\tbool\nif B\nconfig C\n\tbool\nendif # B\nendif\nif D\nendif\n";
        check(
            "Kconfig",
            text,
            on,
            (
                off,
                &["1: everything until its `endif` is never there any more"],
            ),
        );
        let choice = "choice\nconfig OLD\n\tbool\nconfig NEW\n\tbool\nendchoice\n";
        let (_, left) = settled("Kconfig", choice, true);
        assert_eq!(left, ["2: it is in a choice: the others depend on it"]);
    }

    #[test]
    fn makefile() {
        let text = "obj-$(CONFIG_OLD) += a.o \\
\tb.o
obj-$(CONFIG_OLDER) += c.o
ifeq ($(CONFIG_OLD),y)
CFLAGS += -DA
ifdef B
obj-y += b.o
endif
else ifdef CONFIG_C
CFLAGS += -DC
else
CFLAGS += -DD
endif
";
        let on = "obj-y += a.o \\
\tb.o
obj-$(CONFIG_OLDER) += c.o
CFLAGS += -DA
ifdef B
obj-y += b.o
endif
";
        let off = "obj-$(CONFIG_OLDER) += c.o
ifdef CONFIG_C
CFLAGS += -DC
else
CFLAGS += -DD
endif
";
        check("Makefile", text, on, (off, &[]));
        let text = "ifneq ($(CONFIG_OLD),)\na = 1\nendif\nb = $(if $(CONFIG_OLD),1,2)\n";
        let (new, left) = settled("lib/Makefile", text, true);
        assert_eq!(
            (&*new, &left[..]),
            (
                "a = 1\nb = $(if $(CONFIG_OLD),1,2)\n",
                &["4: it is still there".to_owned()][..]
            )
        );
    }

    #[test]
    fn values() {
        let text = "CONFIG_A=y\nCONFIG_OLD=y\n# CONFIG_OLD is not set\nCONFIG_OLDER=y\n";
        check(
            "a_defconfig",
            text,
            "CONFIG_A=y\nCONFIG_OLDER=y\n",
            ("CONFIG_A=y\nCONFIG_OLDER=y\n", &[]),
        );
    }
}
