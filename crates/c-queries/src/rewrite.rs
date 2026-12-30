//! Small changes of the code around the cursor: a macro becomes its text, the two sides of `==` or of an `if` are swapped, and the code of
//! a function goes from its header to its `.c` file, or back.

use std::ops::Range;

use c_linker::{Kind, Place, Project};
use c_parser::{Directives, Source, Token, TokenKind, is_header};

use crate::expand::macro_text;
use crate::moving::{Changes, without_words};
use crate::pair::{function_at, head_of, with_condition};
use crate::versions::lines_of;
use crate::{Code, partners};

/// A change, and what to call it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rewrite {
    pub title: String,
    pub changes: Changes,
}

/// What can be changed at an offset.
pub fn rewrites(code: &Code, path: &str, text: &[u8], offset: usize) -> Vec<Rewrite> {
    let words = Words::new(path, text);
    let here = |title: String, edits: Vec<(Range<usize>, String)>| Rewrite {
        title,
        changes: vec![(path.to_owned(), edits)],
    };
    let mut found = Vec::new();
    if let Some(at) = words.at(offset) {
        found.extend(words.swapped(at).map(|(title, edits)| here(title, edits)));
        found.extend(
            words
                .inverted(at)
                .map(|edits| here("invert this `if`".into(), edits)),
        );
        found.extend(
            words
                .replaced(code, path, at)
                .map(|(name, edit)| here(format!("replace `{name}` by its text"), vec![edit])),
        );
    }
    found.extend(move_body(code, path, text, offset));
    found
}

/// What to replace, and with what.
type Edits = Vec<(Range<usize>, String)>;

/// The test, the first branch, the `else` and the second branch.
type Branches = (Range<usize>, Range<usize>, usize, Range<usize>);

/// The words and the signs of a file, without the comments.
struct Words<'t> {
    text: &'t [u8],
    list: Vec<Token>,
    is_directive: Vec<bool>,
}

/// How strong a binary operator is. A bigger number is done first.
fn strength(operator: &str) -> Option<u8> {
    Some(match operator {
        "*" | "/" | "%" => 10,
        "+" | "-" => 9,
        "<<" | ">>" => 8,
        "<" | ">" | "<=" | ">=" => 7,
        "==" | "!=" => 6,
        "&" => 5,
        "^" => 4,
        "|" => 3,
        "&&" => 2,
        "||" => 1,
        _ => return None,
    })
}

/// The same with its two sides swapped.
fn mirrored(operator: &str) -> Option<&str> {
    Some(match operator {
        "==" | "!=" | "+" | "*" | "&" | "|" | "^" => operator,
        "<" => ">",
        ">" => "<",
        "<=" => ">=",
        ">=" => "<=",
        _ => return None,
    })
}

const ASSIGNMENTS: [&str; 11] = [
    "=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>=",
];

impl<'t> Words<'t> {
    fn new(path: &str, text: &'t [u8]) -> Self {
        let source = Source::of_file(path, text);
        let all = source.tokens();
        let directives = Directives::read(&source, &all);
        let list: Vec<Token> = all
            .into_iter()
            .filter(|token| token.kind.is_significant())
            .collect();
        let mut lines = directives.list.iter().peekable();
        let is_directive = list.iter().map(|token| {
            while lines.next_if(|line| line.end <= token.start()).is_some() {}
            lines.peek().is_some_and(|line| line.start <= token.start())
        });
        Self {
            text,
            is_directive: is_directive.collect(),
            list,
        }
    }

    /// The word at an offset, or just before it.
    fn at(&self, offset: usize) -> Option<usize> {
        let after = self.list.partition_point(|token| token.start() <= offset);
        let at = after.checked_sub(1)?;
        let is_there = offset < self.list[at].end();
        let is_code = !self.is_directive[at];
        (is_there && is_code).then_some(at)
    }

    fn raw(&self, at: usize) -> &'t str {
        let text = self
            .list
            .get(at)
            .map(|token| &self.text[token.start()..token.end()]);
        text.and_then(|text| std::str::from_utf8(text).ok())
            .unwrap_or_default()
    }

    fn is(&self, at: usize, texts: &[&str]) -> bool {
        at < self.list.len() && texts.contains(&self.raw(at))
    }

    fn kind(&self, at: usize) -> Option<TokenKind> {
        self.list.get(at).map(|token| token.kind)
    }

    /// The other bracket. `None` when an `#if` is between them.
    fn pair(&self, at: usize) -> Option<usize> {
        let is_open = self.is(at, &["(", "[", "{"]);
        let mut depth = 0;
        let mut step = |at: usize| {
            match self.raw(at) {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => depth -= 1,
                _ => {}
            }
            depth == 0 || self.is_directive[at]
        };
        let found = match is_open {
            true => (at..self.list.len()).find(|&at| step(at)),
            false => (0..=at).rev().find(|&at| step(at)),
        };
        found.filter(|&at| !self.is_directive[at])
    }

    fn range(&self, words: &Range<usize>) -> Range<usize> {
        self.list[words.start].start()..self.list[words.end - 1].end()
    }

    fn string(&self, words: &Range<usize>) -> String {
        String::from_utf8_lossy(&self.text[self.range(words)]).into_owned()
    }

    /// Whether a word ends a value, so that the sign after it is between two values.
    fn ends_value(&self, at: usize) -> bool {
        match self.kind(at) {
            Some(TokenKind::Number | TokenKind::String | TokenKind::Character) => true,
            Some(TokenKind::Word) => {
                !self.is(at, &["return", "case", "sizeof", "else", "do", "goto"])
            }
            _ => self.is(at, &[")", "]", "++", "--"]),
        }
    }

    fn is_binary(&self, at: usize) -> bool {
        strength(self.raw(at)).is_some() && at > 0 && self.ends_value(at - 1)
    }

    /// The words before an operator that are its left side.
    fn left(&self, operator: usize) -> Option<Range<usize>> {
        let own = strength(self.raw(operator))?;
        let mut start = operator;
        while start > 0 {
            let at = start - 1;
            if self.is_directive[at] {
                return None;
            }
            if self.is(at, &[")", "]", "}"]) {
                let open = self.pair(at)?;
                // `if (a) b == c;`
                let is_test = open > 0 && self.is(open - 1, &["if", "while", "for", "switch"]);
                if is_test || self.is(at, &["}"]) {
                    break;
                }
                start = open;
                continue;
            }
            let is_end = self.is(
                at,
                &[
                    "(", "[", "{", ",", ";", "?", ":", "return", "case", "else", "do",
                ],
            ) || ASSIGNMENTS.contains(&self.raw(at))
                || self.is_binary(at) && strength(self.raw(at)).is_some_and(|other| other < own);
            if is_end {
                break;
            }
            start = at;
        }
        (start < operator).then_some(start..operator)
    }

    fn right(&self, operator: usize) -> Option<Range<usize>> {
        let own = strength(self.raw(operator))?;
        let mut end = operator + 1;
        while end < self.list.len() {
            if self.is_directive[end] {
                return None;
            }
            if self.is(end, &["(", "[", "{"]) {
                end = self.pair(end)? + 1;
                continue;
            }
            let is_end = self.is(end, &[")", "]", "}", ",", ";", "?", ":"])
                || ASSIGNMENTS.contains(&self.raw(end))
                || end > operator + 1
                    && self.is_binary(end)
                    && strength(self.raw(end)).is_some_and(|other| other <= own);
            if is_end {
                break;
            }
            end += 1;
        }
        (end > operator + 1).then_some(operator + 1..end)
    }

    /// Whether computing something else before could change it.
    fn acts(&self, words: &Range<usize>) -> bool {
        words.clone().any(|at| {
            let is_call = self.is(at, &["("]) && at > words.start && self.ends_value(at - 1);
            is_call || self.is(at, &["++", "--"]) || ASSIGNMENTS.contains(&self.raw(at))
        })
    }

    /// Swaps the two sides of the operator at a word.
    fn swapped(&self, at: usize) -> Option<(String, Edits)> {
        let operator = self.raw(at);
        let other = mirrored(operator).filter(|_| self.is_binary(at))?;
        let (left, right) = (self.left(at)?, self.right(at)?);
        // `(type)*a`, and `type * a;`.
        if matches!(operator, "*" | "&" | "+") {
            let is_cast = self.is(at - 1, &[")"]) && {
                let open = self.pair(at - 1)?;
                let is_call = open > 0 && self.ends_value(open - 1);
                let is_type = |at: usize| {
                    let is_word = self.kind(at) == Some(TokenKind::Word);
                    is_word || self.is(at, &["*"])
                };
                !is_call && (open + 1..at - 1).all(is_type)
            };
            let is_declaration = operator != "+"
                && (left.clone()).all(|at| self.kind(at) == Some(TokenKind::Word))
                && (left.start == 0 || self.is(left.start - 1, &[";", "{", "}", "(", ","]));
            if is_cast || is_declaration {
                return None;
            }
        }
        if self.acts(&left) && self.acts(&right) {
            return None;
        }
        // `a - b + c` becomes `c + (a - b)`.
        let own = strength(operator);
        let is_same = left.clone().any(|at| {
            let is_inside = left.clone().any(|open| {
                self.is(open, &["(", "[", "{"])
                    && self
                        .pair(open)
                        .is_some_and(|close| (open..close).contains(&at))
            });
            !is_inside && self.is_binary(at) && strength(self.raw(at)) == own
        });
        let (mut first, second) = (self.string(&left), self.string(&right));
        if is_same {
            if !matches!(operator, "+" | "*" | "&" | "|" | "^") {
                return None;
            }
            first = format!("({first})");
        }
        let operator_range = self.range(&(at..at + 1));
        let mut edits = vec![(self.range(&left), second), (self.range(&right), first)];
        if other != operator {
            edits.insert(1, (operator_range, other.to_owned()));
        }
        Some((format!("swap the two sides of `{operator}`"), edits))
    }

    /// The last word of a branch of an `if`. `None` when it isn't simple.
    fn end_of_branch(&self, at: usize) -> Option<usize> {
        if self.is(at, &["{"]) {
            return self.pair(at);
        }
        const OTHERS: [&str; 10] = [
            "if", "for", "while", "do", "switch", "else", "case", "default", "}", "",
        ];
        if self.is(at, &OTHERS) {
            return None;
        }
        let mut end = at;
        while end < self.list.len() && !self.is_directive[end] {
            if self.is(end, &["(", "[", "{"]) {
                end = self.pair(end)?;
            } else if self.is(end, &[";"]) {
                return Some(end);
            } else if self.is(end, &["}", ")", "]"]) {
                return None;
            }
            end += 1;
        }
        None
    }

    /// Swaps the two branches of the `if` at a word, or of its `else`.
    fn inverted(&self, at: usize) -> Option<Vec<(Range<usize>, String)>> {
        let own = match self.raw(at) {
            "if" => at,
            // The nearest `if` before it that ends there.
            "else" => (0..at).rev().find(|&own| {
                self.is(own, &["if"])
                    && self.branches(own).is_some_and(|(_, _, word, _)| word == at)
            })?,
            _ => return None,
        };
        let (test, then, _, other) = self.branches(own)?;
        Some(vec![
            (self.range(&test), self.opposite(&test)),
            (self.range(&then), self.string(&other)),
            (self.range(&other), self.string(&then)),
        ])
    }

    fn branches(&self, own: usize) -> Option<Branches> {
        let open = own + 1;
        let close = self.pair(open).filter(|_| self.is(open, &["("]))?;
        let then = close + 1..self.end_of_branch(close + 1)? + 1;
        let word = then.end;
        if !self.is(word, &["else"]) || open + 1 == close {
            return None;
        }
        let other = word + 1..self.end_of_branch(word + 1)? + 1;
        // Not one that is only there in some builds.
        let all = own..other.end;
        (!all.clone().any(|at| self.is_directive[at])).then_some((
            open + 1..close,
            then,
            word,
            other,
        ))
    }

    fn opposite(&self, test: &Range<usize>) -> String {
        let text = self.string(test);
        // The operators that are in no other bracket.
        let mut operators = Vec::new();
        let mut at = test.start;
        while at < test.end {
            if self.is(at, &["(", "[", "{"]) {
                at = self.pair(at).unwrap_or(at);
            } else if self.is_binary(at)
                || self.is(at, &["?", ":", ","])
                || ASSIGNMENTS.contains(&self.raw(at))
            {
                operators.push(at);
            }
            at += 1;
        }
        match operators[..] {
            [] if self.is(test.start, &["!"]) => {
                let inside = self.string(&(test.start + 1..test.end));
                let open = test.start + 1;
                let is_whole = self.is(open, &["("]) && self.pair(open) == Some(test.end - 1);
                match is_whole {
                    true => self.string(&(open + 1..test.end - 1)),
                    false => inside,
                }
            }
            [] => format!("!{text}"),
            [one] if self.is(one, &["==", "!="]) => {
                let range = self.range(&(one..one + 1));
                let start = self.range(test).start;
                let other = if self.is(one, &["=="]) { "!=" } else { "==" };
                let (before, after) = (range.start - start, range.end - start);
                format!("{}{other}{}", &text[..before], &text[after..])
            }
            _ => format!("!({text})"),
        }
    }

    /// Replaces a macro by the text of its definition, with its arguments. The macros inside stay.
    fn replaced(
        &self,
        code: &Code,
        path: &str,
        at: usize,
    ) -> Option<(String, (Range<usize>, String))> {
        if self.kind(at) != Some(TokenKind::Word) {
            return None;
        }
        let name = self.raw(at);
        let own = self.range(&(at..at + 1));
        // `-DNAME=...`: the build can give another one.
        let project = code.project;
        let file = project.find_file(path)?;
        if project.is_given(project.find_name(name)?, file) {
            return None;
        }
        let (length, text) = macro_text(code, path, self.text, own.start)?;
        // The parentheses of the call.
        let end = match length {
            0 => own.end,
            _ => self.range(&(at..self.pair(at + 1)? + 1)).end,
        };
        let range = own.start..end;
        let written = self.text.get(range.clone())?;
        let has_comment = written.windows(2).any(|two| two == b"/*" || two == b"//");
        if text.is_empty() || text == name || has_comment {
            return None;
        }
        // The next lines are aligned with this one.
        let line = self.text[..own.start]
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |end| end + 1);
        let indent = self.text[line..]
            .iter()
            .take_while(|byte| matches!(byte, b' ' | b'\t'));
        let indent: String = indent.map(|&byte| char::from(byte)).collect();
        let text = text.replace('\n', &format!("\n{indent}"));
        Some((name.to_owned(), (range, text)))
    }
}

/// Moves the code of a function between a header and its `.c` file. What stays in the header is its declaration.
fn move_body(code: &Code, path: &str, text: &[u8], offset: usize) -> Option<Rewrite> {
    let project = code.project;
    let file = project
        .find_file(path)
        .filter(|&file| project.has_text(file, text))?;
    let place = function_at(project, file, text, offset)?;
    let one = project.declared(place);
    let name = project.name(one.name());
    let is_written = text.get(one.word()) == Some(name.as_bytes())
        && text[one.word().end..].trim_ascii_start().starts_with(b"(");
    if !one.is_defined() || !is_written || name == "main" {
        return None;
    }
    // Its other places. A macro with the same name, or a function in assembly, isn't something that we can follow.
    let same: Vec<Place> = project.declared_as(one.name()).to_vec();
    let is_function = |place: &Place| project.declared(*place).kind == Kind::Function;
    let others = same.iter().copied().filter(|&other| other != place);
    let others: Vec<Place> = others.collect();
    if !same.iter().all(is_function) || !project.elsewhere(name).is_empty() {
        return None;
    }
    let mover = Body {
        code,
        project,
        place,
        name,
        text,
    };
    match is_header(path) {
        true => mover.to_source(path, &others),
        false => mover.to_header(path, &others),
    }
}

struct Body<'b, 'p> {
    code: &'b Code<'p>,
    project: &'p Project,
    /// The definition.
    place: Place,
    name: &'p str,
    text: &'b [u8],
}

const INLINE: [&str; 6] = [
    "static",
    "inline",
    "__inline",
    "__inline__",
    "extern",
    "__always_inline",
];

impl Body<'_, '_> {
    /// What the function uses, where it is declared. `None` when something isn't clear.
    fn needed(&self) -> Option<Vec<Vec<Place>>> {
        let range = self.project.declared(self.place).range();
        let view = c_linker::View::new(self.project, self.place.file);
        let uses = view.file().uses().iter();
        let uses = uses.filter(|used| range.contains(&used.start()) && !used.is_local());
        let mut found = Vec::new();
        for used in uses {
            let Some(links) = view.links(used) else {
                continue;
            };
            let places = links.list.iter().map(|link| link.place);
            let places: Vec<Place> = places.chain(links.declared.iter().copied()).collect();
            if used.name() != self.project.declared(self.place).name() && !places.is_empty() {
                found.push(places);
            }
        }
        Some(found)
    }

    fn head(&self) -> Option<String> {
        let head = head_of(self.text, self.project.declared(self.place))?;
        Some(String::from_utf8_lossy(head).into_owned())
    }

    fn change(
        &self,
        (path, target): (&str, &str),
        own: Range<usize>,
        first: String,
        other: (Range<usize>, String),
    ) -> Rewrite {
        Rewrite {
            title: format!("move the code of `{}` to `{target}`", self.name),
            changes: vec![
                (path.to_owned(), vec![(own, first)]),
                (target.to_owned(), vec![other]),
            ],
        }
    }

    /// From a header: its declaration stays, without `static inline`.
    fn to_source(&self, path: &str, others: &[Place]) -> Option<Rewrite> {
        let project = self.project;
        let one = project.declared(self.place);
        if !others.is_empty() {
            return None;
        }
        let [target] = &partners(self.code, path)[..] else {
            return None;
        };
        let file = project
            .find_file(target)
            .filter(|_| target.ends_with(".c"))?;
        let is_seen = |place: &Place| project.sees(file, place.file) || place.file == file;
        let is_known = |places: &Vec<Place>| places.iter().any(is_seen);
        if !project.sees(file, self.place.file) || !self.needed()?.iter().all(is_known) {
            return None;
        }
        let other = (self.code.read)(target)?;
        let range = one.range();
        let head = self.head()?;
        let plain = without_words(&head, &INLINE);
        let body = &self.text[range.start + head.len()..range.end];
        let body = String::from_utf8_lossy(body).into_owned();
        let when = project.condition_at(self.place.file, one.start());
        let text = with_condition(when, &format!("{plain}{body}\n"));
        let gap = match (
            other.ends_with(b"\n\n") || other.is_empty(),
            other.ends_with(b"\n"),
        ) {
            (true, _) => "",
            (_, true) => "\n",
            _ => "\n\n",
        };
        let end = other.len();
        Some(self.change(
            (path, target),
            range,
            format!("{plain};"),
            (end..end, format!("{gap}{text}")),
        ))
    }

    /// From a `.c` file: its declaration in the header becomes `static inline`, with the code.
    fn to_header(&self, path: &str, others: &[Place]) -> Option<Rewrite> {
        let project = self.project;
        let one = project.declared(self.place);
        let [half] = others else { return None };
        let target = project.file(half.file).path();
        let declared = project.declared(*half);
        if !is_header(target)
            || declared.is_defined()
            || one.is_static()
            || !project.sees(self.place.file, half.file)
            || *project.condition_at(half.file, declared.start())
                != *project.condition_at(self.place.file, one.start())
                && *project.condition_at(self.place.file, one.start())
                    != c_parser::Condition::Always
        {
            return None;
        }
        // The header has to know all that it uses, before.
        let is_known = |places: &Vec<Place>| {
            places.iter().any(|place| match place.file == half.file {
                true => project.declared(*place).start() < declared.start(),
                false => {
                    place.file != self.place.file
                        && project.reads_before(self.place.file, place.file, half.file)
                        && project.sees(half.file, place.file)
                }
            })
        };
        // The names of the system can come from an `#include` of the `.c` file.
        let view = c_linker::View::new(project, self.place.file);
        let range = one.range();
        let system = view.file().uses().iter().filter(|used| {
            let is_ours = used.name() == one.name();
            range.contains(&used.start()) && !used.is_local() && !used.is_test() && !is_ours
        });
        let mut system = system.filter(|used| {
            let links = view.links(used);
            links.is_some_and(|links| links.list.is_empty() && links.declared.is_empty())
        });
        // The structures that only the `.c` file knows.
        let body = &self.text[range.clone()];
        let source = Source::new(body);
        let words: Vec<Token> = source
            .tokens()
            .into_iter()
            .filter(|token| token.kind.is_significant())
            .collect();
        let has_fields = words.windows(2).all(|two| {
            let is_access = matches!(source.raw_text(&two[0]), b"." | b"->");
            if !is_access || two[1].kind != TokenKind::Word {
                return true;
            }
            let name = String::from_utf8_lossy(source.raw_text(&two[1])).into_owned();
            project.find_name(&name).is_some_and(|id| {
                let mut files = project.with_field(id).iter();
                files.any(|&file| file == half.file || project.sees(half.file, file))
            })
        });
        if system.next().is_some() || !has_fields || !self.needed()?.iter().all(is_known) {
            return None;
        }
        let other = (self.code.read)(target)?;
        let old = declared.range();
        let is_whole = other.get(declared.word()) == Some(self.name.as_bytes())
            && other.get(old.clone())?.trim_ascii_end().ends_with(b";");
        // `int a(void), b(void);`
        let is_alone = !other[declared.word().end..old.end]
            .windows(2)
            .any(|two| two == b"),");
        if !is_whole || !is_alone {
            return None;
        }
        let head = self.head()?;
        let body =
            String::from_utf8_lossy(&self.text[range.start + head.len()..range.end]).into_owned();
        let plain = without_words(&head, &INLINE);
        let lines = lines_of(path, self.text, one);
        let mut gone = lines.start..(lines.end + 1).min(self.text.len());
        let has_marks = self.text[gone.end..]
            .split(|byte| *byte == b'\n')
            .next()
            .is_some_and(|line| {
                line.windows(self.name.len())
                    .any(|part| part == self.name.as_bytes())
            });
        // `EXPORT_SYMBOL(size);`
        if has_marks {
            return None;
        }
        // The comment above it, when the header has none.
        if self.text[..gone.start].ends_with(b"\n\n") && self.text[gone.end..].starts_with(b"\n") {
            gone.end += 1;
        }
        Some(self.change(
            (path, target),
            gone,
            String::new(),
            (old, format!("static inline {}{body}", plain.trim_start())),
        ))
    }
}
