//! What is around a place, while it is being typed: a call, a `switch`, and what the value there is for.

use std::ops::Range;

use super::{Open, Unfinished};
use crate::code::{Bracket, Code, Shape};
use crate::directive::Directives;
use crate::source::Source;

/// The call whose arguments are being written: `run(a, `.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenCall {
    /// The name before the parenthesis: the function, the macro, or the pointer.
    pub name: Range<usize>,
    /// The number of commas before the cursor.
    pub argument: usize,
}

/// Those that have parentheses, and are not a call.
const NOT_CALLED: [&str; 14] = [
    "if",
    "while",
    "for",
    "switch",
    "return",
    "sizeof",
    "case",
    "defined",
    "typeof",
    "__typeof__",
    "_Alignof",
    "alignof",
    "asm",
    "__asm__",
];

impl OpenCall {
    /// `None` when no call is open at this place. Between two functions, a macro can be called, but `int run(int a` declares
    /// something.
    pub fn read(bytes: &[u8], offset: usize) -> Option<Self> {
        let source = Source::new(bytes.get(..offset)?);
        let tokens = &source.tokens();
        let directives = Directives::read(&source, tokens);
        let last = directives.list.last();
        if last.is_some_and(|line| line.start <= offset && offset < line.end) {
            return None;
        }
        let code = Code {
            source: &source,
            tokens,
        };
        let open = Unfinished::read(code, &directives).brackets;
        let lines = Lines {
            code,
            directives: &directives,
        };
        let is_code = |one: &Open| one.shape == Shape::Curly && !one.is_value;
        let is_inside = open.iter().any(is_code);
        for (number, one) in open.iter().enumerate().rev() {
            // `run((struct a){ 1, ` is still in the call.
            let around = number.checked_sub(1).map(|around| open[around].shape);
            if is_code(one) && around != Some(Shape::Round) {
                return None;
            }
            let name = Some(one).filter(|one| one.shape == Shape::Round);
            let name = name.and_then(|one| called(&lines, one.index));
            if let Some(name) = name {
                return (!is_declared(&lines, name, is_inside)).then(|| Self {
                    name: tokens[name].start()..tokens[name].end(),
                    argument: count_commas(&lines, one.index),
                });
            }
        }
        None
    }
}

/// The `switch` around a `case` that is being written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenSwitch {
    /// The offsets of its value, with the parentheses.
    pub value: Range<usize>,
    /// The names that already have a `case`, before the cursor and after it.
    pub cases: Vec<Box<str>>,
}

impl OpenSwitch {
    /// `None` when the word at this offset isn't just after a `case`.
    pub fn read(bytes: &[u8], offset: usize) -> Option<Self> {
        let before = bytes.get(..offset)?;
        let is_word = |byte: &u8| byte.is_ascii_alphanumeric() || *byte == b'_' || !byte.is_ascii();
        let length = before.iter().rev().take_while(|byte| is_word(byte)).count();
        let before = &before[..offset - length];
        if !before.trim_ascii_end().ends_with(b"case") {
            return None;
        }
        let source = Source::new(before);
        let tokens = &source.tokens();
        let directives = &Directives::read(&source, tokens);
        let code = Code {
            source: &source,
            tokens,
        };
        let lines = Lines { code, directives };
        let last = lines.before(tokens.len()).next()?;
        if !code.is(last, "case") {
            return None;
        }
        let open = Unfinished::read(code, directives).brackets;
        let curly = open.iter().filter(|one| one.shape == Shape::Curly).rev();
        let mut found = curly.filter_map(|one| Some((one.index, switched(&lines, one.index)?)));
        let (open, (first, last)) = found.next()?;
        Some(Self {
            value: tokens[first].start()..tokens[last].end(),
            cases: cases(&bytes[tokens[open].start()..]),
        })
    }
}

/// The parentheses of the `switch` that a brace opens.
fn switched(lines: &Lines, open: usize) -> Option<(usize, usize)> {
    let code = lines.code;
    let mut before = lines.before(open);
    let last = before.next().filter(|&last| code.is(last, ")"))?;
    let mut depth = 1;
    let first = before.find(|&at| {
        match code.bracket(at) {
            Some(Bracket::Close(Shape::Round)) => depth += 1,
            Some(Bracket::Open(Shape::Round)) => depth -= 1,
            _ => {}
        }
        depth == 0
    })?;
    let word = before.next()?;
    code.is(word, "switch").then_some((first, last))
}

/// The names after each `case` of the block that starts there.
fn cases(block: &[u8]) -> Vec<Box<str>> {
    let source = Source::new(block);
    let tokens = &source.tokens();
    let code = Code {
        source: &source,
        tokens,
    };
    let mut found = Vec::new();
    let mut depth = 0;
    let mut is_after = false;
    for index in (0..tokens.len()).filter(|&index| tokens[index].kind.is_significant()) {
        match code.bracket(index) {
            Some(Bracket::Open(Shape::Curly)) => depth += 1,
            Some(Bracket::Close(Shape::Curly)) => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            break;
        }
        // The one that is being written has no name yet.
        let is_name = code.is_word(index) && !code.is_in(index, &["case", "default"]);
        if is_after && depth == 1 && is_name {
            found.push(code.string(index).into());
        }
        is_after = code.is(index, "case");
    }
    found
}

/// The tokens of a text, without its directives: an `#endif` can be just before a call.
struct Lines<'c, 's, 'a> {
    code: Code<'s, 'a>,
    directives: &'c Directives,
}

impl Lines<'_, '_, '_> {
    fn is_code(&self, index: usize) -> bool {
        let token = &self.code.tokens[index];
        let list = &self.directives.list;
        let next = list.partition_point(|line| line.start <= token.start());
        let is_directive = next > 0 && token.start() < list[next - 1].end;
        token.kind.is_significant() && !is_directive
    }

    /// The tokens before one, from the last one.
    fn before(&self, index: usize) -> impl Iterator<Item = usize> {
        (0..index).rev().filter(|&at| self.is_code(at))
    }
}

/// The name that the parenthesis at an index calls.
fn called(lines: &Lines, open: usize) -> Option<usize> {
    let code = lines.code;
    let mut before = lines.before(open);
    let mut last = before.next()?;
    // `a[1](b)`
    while code.is(last, "]") {
        let mut depth = 1;
        while depth > 0 {
            last = before.next()?;
            match code.bracket(last) {
                Some(Bracket::Close(Shape::Square)) => depth += 1,
                Some(Bracket::Open(Shape::Square)) => depth -= 1,
                _ => {}
            }
        }
        last = before.next()?;
    }
    // `(*a)(b)`, and not `(int)(b)`
    if code.is(last, ")") {
        let name = before.next().filter(|&name| code.is_word(name))?;
        let is_pointer = before.take_while(|&at| !code.is(at, "(")).last();
        return is_pointer
            .filter(|&first| code.is(first, "*"))
            .map(|_| name);
    }
    let is_called = |name: &str| !NOT_CALLED.contains(&name);
    Some(last).filter(|&name| code.is_word(name) && is_called(&code.string(name)))
}

/// Whether a type is before a name: `int run(int a` declares it. `a * run(b` can only be written in a function, and
/// `static DEFINE_MUTEX(a` uses a macro.
fn is_declared(lines: &Lines, name: usize, is_inside: bool) -> bool {
    let code = lines.code;
    let mut before = lines.before(name).peekable();
    let mut is_pointer = false;
    while before.next_if(|&at| code.is(at, "*")).is_some() {
        is_pointer = true;
    }
    let is_statement =
        |word: &str| ["return", "else", "do", "case", "goto", "static", "extern"].contains(&word);
    let last = before.next();
    let is_type = last.is_some_and(|last| code.is_word(last) && !is_statement(&code.string(last)));
    is_type && (!is_pointer || !is_inside)
}

/// The commas after an open parenthesis, outside the brackets that are inside.
fn count_commas(lines: &Lines, open: usize) -> usize {
    let code = lines.code;
    let mut depth = 0usize;
    let mut count = 0;
    let inside = (open + 1..code.tokens.len()).filter(|&index| lines.is_code(index));
    for index in inside {
        match code.bracket(index) {
            Some(Bracket::Open(_)) => depth += 1,
            Some(Bracket::Close(_)) => depth = depth.saturating_sub(1),
            None => count += usize::from(depth == 0 && code.is(index, ",")),
        }
    }
    count
}

/// What a value that is being written is for: it says its type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Purpose {
    pub kind: PurposeKind,
    /// `&` is just before the cursor.
    pub is_address: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PurposeKind {
    /// The same type as another value.
    Like(Other),
    /// An argument of this call.
    Argument(OpenCall),
    /// `return `: the offsets of the function, from its first word to its parentheses.
    Returned {
        head: Range<usize>,
        name: Range<usize>,
    },
}

/// `a->b[1]` in `a->b[1] = `.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Other {
    /// The offsets of its last name: `b`.
    pub name: Range<usize>,
    /// How many times something is taken out of it: `b[1]` or `*b`.
    pub depth: usize,
    /// It is declared there: `int b = `.
    pub is_declared: bool,
}

const COMPARED: [&str; 11] = [
    "=", "==", "!=", "<", ">", "<=", ">=", "|=", "&=", "+=", "-=",
];

impl Purpose {
    /// `None` when nothing says what the value at this offset is for.
    pub fn read(bytes: &[u8], offset: usize) -> Option<Self> {
        let before = bytes.get(..offset)?;
        let is_word = |byte: &u8| byte.is_ascii_alphanumeric() || *byte == b'_' || !byte.is_ascii();
        let length = before.iter().rev().take_while(|byte| is_word(byte)).count();
        let start = offset - length;
        let source = Source::new(&before[..start]);
        let tokens = &source.tokens();
        let directives = &Directives::read(&source, tokens);
        let code = Code {
            source: &source,
            tokens,
        };
        let lines = Lines { code, directives };
        let mut last = lines.before(tokens.len()).peekable();
        let is_address = last.next_if(|&last| code.is(last, "&")).is_some();
        let last = last.next()?;
        let kind = if code.is_in(last, &COMPARED) {
            PurposeKind::Like(other(&lines, last)?)
        } else if code.is_in(last, &["(", ","]) {
            PurposeKind::Argument(OpenCall::read(bytes, start)?)
        } else if code.is(last, "return") {
            let open = Unfinished::read(code, directives).brackets;
            let (head, name) = head(&lines, open.first()?.index)?;
            PurposeKind::Returned { head, name }
        } else {
            return None;
        };
        Some(Self { kind, is_address })
    }
}

/// The value before an operator.
fn other(lines: &Lines, operator: usize) -> Option<Other> {
    let code = lines.code;
    let offsets = |at: usize| code.tokens[at].start()..code.tokens[at].end();
    let mut before = lines.before(operator).peekable();
    let mut depth = 0;
    let mut last = before.next()?;
    let mut name = None;
    'parts: loop {
        // `a[1]` and `a(b)`
        while let Some(Bracket::Close(shape)) = code.bracket(last) {
            let mut left = 1;
            while left > 0 {
                last = before.next()?;
                match code.bracket(last) {
                    Some(Bracket::Close(_)) => left += 1,
                    Some(Bracket::Open(_)) => left -= 1,
                    None => {}
                }
            }
            depth += usize::from(shape == Shape::Square && name.is_none());
            let is_after = |&at: &usize| {
                let is_name = code.is_word(at) && !code.is_in(at, &["if", "while", "for"]);
                is_name || code.is_in(at, &[")", "]"])
            };
            match before.next_if(is_after) {
                Some(next) => last = next,
                // `(*a)->b`
                None => break 'parts,
            }
        }
        if !code.is_word(last) {
            return None;
        }
        name = name.or(Some(last));
        if before.next_if(|&at| code.is_in(at, &[".", "->"])).is_none() {
            break;
        }
        // `{ .a = `
        let is_start = |&at: &usize| code.is_word(at) || code.is_in(at, &[")", "]"]);
        match before.next_if(is_start) {
            Some(next) => last = next,
            None => break,
        }
    }
    let mut stars = 0;
    while before.next_if(|&at| code.is(at, "*")).is_some() {
        stars += 1;
    }
    let is_statement = |at: usize| code.is_in(at, &["return", "else", "do", "case"]);
    let is_declared = before
        .peek()
        .is_some_and(|&at| code.is_word(at) && !is_statement(at));
    Some(Other {
        name: offsets(name?),
        depth: if is_declared { depth } else { depth + stars },
        is_declared,
    })
}

/// The start of a function up to its parentheses, and its name, from the brace of its code.
fn head(lines: &Lines, open: usize) -> Option<(Range<usize>, Range<usize>)> {
    let code = lines.code;
    let mut before = lines.before(open);
    before.find(|&at| code.is(at, ")"))?;
    let mut left = 1;
    before.find(|&at| {
        left += usize::from(code.is(at, ")"));
        left -= usize::from(code.is(at, "("));
        left == 0
    })?;
    let name = before.next().filter(|&at| code.is_word(at))?;
    let first = before
        .take_while(|&at| !code.is_in(at, &[";", "}"]))
        .last()?;
    let end = code.tokens[name].end();
    Some((
        code.tokens[first].start()..end,
        code.tokens[name].start()..end,
    ))
}
