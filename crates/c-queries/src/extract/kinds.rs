//! The type of an expression, as it has to be written in front of a new variable. `None` each time that it isn't clear: a wrong type
//! changes what the program does.

use std::ops::Range;

use c_parser::{Source, Token, TokenKind};

use crate::hover::hover;
use crate::{Code, Shown};

/// `const char *`, or `struct queue *`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kind {
    /// Without the stars: `const char`.
    pub base: String,
    pub stars: usize,
}

impl Kind {
    fn new(base: &str) -> Self {
        Self {
            base: base.to_owned(),
            stars: 0,
        }
    }

    /// `const char *name`
    pub fn declare(&self, name: &str) -> String {
        format!("{} {}{name}", self.base, "*".repeat(self.stars))
    }

    fn is_void(&self) -> bool {
        self.stars == 0 && self.without_const() == "void"
    }

    fn without_const(&self) -> &str {
        self.base.strip_prefix("const ").unwrap_or(&self.base)
    }

    /// How large a number is, for the ones that C has. The others have a name that says nothing.
    fn rank(&self) -> Option<usize> {
        /// Smaller than an `int`, they become one in any operation.
        const SMALL: [&str; 14] = [
            "char",
            "signed char",
            "unsigned char",
            "short",
            "unsigned short",
            "bool",
            "_Bool",
            "int8_t",
            "uint8_t",
            "int16_t",
            "uint16_t",
            "u8",
            "u16",
            "s8",
        ];
        const ORDER: [&str; 10] = [
            "int",
            "unsigned int",
            "long",
            "unsigned long",
            "long long",
            "unsigned long long",
            "float",
            "double",
            "long double",
            "",
        ];
        if self.stars > 0 {
            return None;
        }
        let base = self.without_const();
        if SMALL.contains(&base) {
            return Some(0);
        }
        ORDER.iter().position(|one| *one == base).map(|at| at + 1)
    }

    /// `size_t`, `uint64_t` and the others that are never smaller than an `int`.
    fn is_large(&self) -> bool {
        const LARGE: [&str; 16] = [
            "size_t",
            "ssize_t",
            "off_t",
            "loff_t",
            "ptrdiff_t",
            "intptr_t",
            "uintptr_t",
            "int64_t",
            "uint64_t",
            "u64",
            "s64",
            "time_t",
            "intmax_t",
            "uintmax_t",
            "uint32_t",
            "u32",
        ];
        self.stars == 0 && LARGE.contains(&self.without_const())
    }

    /// The type of `a + b`.
    fn with(&self, other: &Self) -> Option<Self> {
        let int = || Some(Self::new("int"));
        let own = |one: &Self| Some(Self::new(one.without_const()));
        match (self.rank(), other.rank()) {
            (Some(0 | 1), Some(0 | 1)) => int(),
            (Some(one), Some(other_rank)) => own(if one >= other_rank { self } else { other }),
            (Some(0 | 1), None) if other.is_large() => own(other),
            (None, Some(0 | 1)) if self.is_large() => own(self),
            (None, None) if self.is_large() && self.without_const() == other.without_const() => {
                own(self)
            }
            _ => None,
        }
    }
}

const NUMBERS: [&str; 13] = [
    "void", "char", "short", "int", "long", "float", "double", "signed", "unsigned", "bool",
    "_Bool", "__int128", "_Complex",
];

/// What isn't a part of the type of a variable.
const OTHERS: [&str; 14] = [
    "static",
    "extern",
    "register",
    "inline",
    "__inline",
    "__inline__",
    "auto",
    "typedef",
    "_Thread_local",
    "__thread",
    "restrict",
    "__restrict",
    "_Noreturn",
    "noreturn",
];

/// A name with its type, from the code that declares it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declared {
    pub kind: Kind,
    /// `[10]`, `[]`...
    pub arrays: Vec<String>,
    pub is_function: bool,
    /// The whole of it without any value: `int (*run)(int a)`.
    pub text: String,
    /// It points to a function, or it is something else that a type can't say in front of a name.
    pub is_strange: bool,
}

fn is_word(text: &str) -> bool {
    text.starts_with(|one: char| one.is_alphabetic() || one == '_')
}

/// Reads `static const struct queue *a = 1, b[3]`, for one of its names.
pub fn declared(code: &str, name: &str) -> Option<Declared> {
    let source = Source::new(code.as_bytes());
    let tokens = source.tokens();
    let tokens = tokens.iter().filter(|token| token.kind.is_significant());
    let mut words: Vec<String> = tokens
        .map(|token| String::from_utf8_lossy(&source.text(token)).into_owned())
        .collect();
    remove_attributes(&mut words);
    let is = |at: usize, text: &str| words.get(at).is_some_and(|word| word == text);
    let is_tag = |at: usize| ["struct", "union", "enum"].iter().any(|tag| is(at, tag));
    let at = (1..words.len()).find(|&at| is(at, name) && !is_tag(at - 1))?;
    // Where the part of this name starts: after a comma that is not between parentheses.
    let mut depth = 0;
    let mut commas = Vec::new();
    for (number, word) in words[..at].iter().enumerate() {
        match &**word {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth -= 1,
            "," if depth == 0 => commas.push(number),
            _ => {}
        }
    }
    // The type is what is before the first name.
    let first = commas.first().copied().unwrap_or(at);
    let mut count = words[..first]
        .iter()
        .take_while(|word| is_word(word))
        .count();
    if !commas.is_empty() && !words[..first].get(count).is_some_and(|word| word == "*") {
        // `int a, *b`
        count = count.checked_sub(1)?;
    }
    let start = commas.last().map_or(count, |comma| comma + 1);
    let mut base: Vec<&str> = Vec::new();
    let mut is_const = false;
    let mut names: Vec<&str> = Vec::new();
    let mut number = 0;
    while number < count {
        let word = &*words[number];
        number += 1;
        if OTHERS.contains(&word) {
            continue;
        }
        match word {
            "const" => is_const = true,
            "volatile" | "_Atomic" | "typeof" | "__typeof__" => return None,
            "struct" | "union" | "enum" => {
                base = vec![word, words.get(number).filter(|word| is_word(word))?];
                number += 1;
            }
            _ if NUMBERS.contains(&word) => base.push(word),
            _ => names.push(word),
        }
    }
    if base.is_empty() {
        // A macro can be before the type.
        base.push(names.last()?);
    }
    // `long unsigned int`
    if base.iter().all(|word| NUMBERS.contains(word)) && base.len() > 1 {
        let has = |word: &str| base.contains(&word);
        let longs = base.iter().filter(|word| **word == "long").count();
        let mut whole = Vec::new();
        whole.extend(has("unsigned").then_some("unsigned"));
        whole.extend((has("signed") && has("char")).then_some("signed"));
        whole.extend(std::iter::repeat_n("long", longs));
        let rest = ["short", "char", "double"]
            .into_iter()
            .filter(|word| has(word));
        whole.extend(rest);
        if whole.iter().all(|word| *word == "unsigned") {
            whole.push("int");
        }
        base = whole;
    } else if base == ["unsigned"] {
        base = vec!["unsigned", "int"];
    }
    let mut kind = Kind::new(&base.join(" "));
    if is_const {
        kind.base = format!("const {}", kind.base);
    }
    let before = &words[start..at];
    kind.stars = before.iter().filter(|word| *word == "*").count();
    let is_plain = before
        .iter()
        .all(|word| matches!(&**word, "*" | "const" | "restrict" | "__restrict"));
    // `char *const *a`, or `char *const a[2]`: the type of `a[0]` is `char *const`.
    let inner = before.iter().rposition(|word| word == "const");
    let has_inner = inner.is_some_and(|inner| {
        before[inner..].iter().any(|word| word == "*")
            || words.get(at + 1).is_some_and(|word| word == "[")
    });
    let mut arrays = Vec::new();
    let mut end = at + 1;
    while is(end, "[") {
        let close = (end..words.len()).find(|&at| is(at, "]"))?;
        arrays.push(words[end..=close].concat());
        end = close + 1;
    }
    let is_function = is_plain && is(end, "(");
    // `(*run)(int a)`: one is already open.
    let count = |sign: &str| before.iter().filter(|word| *word == sign).count() as i32;
    let mut depth = count("(") - count(")");
    let last = (end..words.len()).find(|&at| {
        match &*words[at] {
            "(" | "[" => depth += 1,
            ")" | "]" => depth -= 1,
            "=" | "," | ";" | ":" | "{" if depth == 0 => return true,
            _ => {}
        }
        depth < 0
    });
    let whole = words[start..last.unwrap_or(words.len())].iter();
    Some(Declared {
        text: format!("{} {}", kind.base, joined(whole.map(|word| &**word))),
        kind,
        arrays,
        is_function,
        is_strange: !is_plain || has_inner,
    })
}

/// `*a[3]`, with a space only where two words follow each other, or after a comma.
fn joined<'w>(words: impl Iterator<Item = &'w str>) -> String {
    let mut out = String::new();
    for word in words {
        let is_after_word = out.ends_with(|one: char| one.is_alphanumeric() || one == '_');
        let is_after_comma = out.ends_with(',');
        if is_after_comma || is_after_word && (is_word(word) || word == "*") {
            out.push(' ');
        }
        out += word;
    }
    out
}

fn remove_attributes(words: &mut Vec<String>) {
    let mut at = 0;
    while at < words.len() {
        if !words[at].starts_with("__attribute") && words[at] != "__THROW" && words[at] != "__asm__"
        {
            at += 1;
            continue;
        }
        let mut end = at + 1;
        let mut depth = 0;
        while end < words.len() && (depth > 0 || words[end] == "(") {
            match &*words[end] {
                "(" => depth += 1,
                ")" => depth -= 1,
                _ => {}
            }
            end += 1;
            if depth == 0 {
                break;
            }
        }
        words.drain(at..end);
    }
}

/// How the name at a place of the file is declared.
pub fn declared_at(code: &Code, path: &str, text: &[u8], word: Range<usize>) -> Option<Declared> {
    let found = hover(code, path, text, word.start)?;
    let read = |one: &Shown| declared(&one.code, &found.name);
    let first = read(found.shown.first()?)?;
    // It is the same thing on all the sides.
    let is_same = |one: Option<Declared>| {
        one.is_some_and(|one| {
            one.kind == first.kind
                && one.arrays.len() == first.arrays.len()
                && one.is_function == first.is_function
        })
    };
    found.shown[1..]
        .iter()
        .all(|one| is_same(read(one)))
        .then_some(first)
}

/// Reads the type of an expression.
pub struct Reader<'r, 'p> {
    pub code: &'r Code<'p>,
    pub path: &'r str,
    pub text: &'r [u8],
    /// Only the words of the expression.
    pub words: &'r [(Range<usize>, String, TokenKind)],
    at: usize,
}

/// The signs with two sides, from those that hold the least.
const SIGNS: [&[&str]; 10] = [
    &["||"],
    &["&&"],
    &["|"],
    &["^"],
    &["&"],
    &["==", "!="],
    &["<", ">", "<=", ">="],
    &["<<", ">>"],
    &["+", "-"],
    &["*", "/", "%"],
];

impl<'r, 'p> Reader<'r, 'p> {
    pub fn new(
        code: &'r Code<'p>,
        path: &'r str,
        text: &'r [u8],
        words: &'r [(Range<usize>, String, TokenKind)],
    ) -> Self {
        Self {
            code,
            path,
            text,
            words,
            at: 0,
        }
    }

    pub fn read(mut self) -> Option<Kind> {
        let found = self.choice()?;
        // A `va_list` can't be copied.
        let is_list = found.base.contains("va_list");
        (self.at == self.words.len() && !found.is_void() && !is_list).then_some(found)
    }

    fn next(&self) -> &'r str {
        self.words.get(self.at).map_or("", |(_, word, _)| word)
    }

    fn take(&mut self, word: &str) -> Option<()> {
        (self.next() == word).then(|| self.at += 1)
    }

    /// `a ? b : c`
    fn choice(&mut self) -> Option<Kind> {
        let first = self.sides(0)?;
        if self.next() != "?" {
            return Some(first);
        }
        self.at += 1;
        let one = self.choice()?;
        self.take(":")?;
        let other = self.choice()?;
        if one == other {
            Some(one)
        } else {
            one.with(&other)
        }
    }

    fn sides(&mut self, level: usize) -> Option<Kind> {
        let Some(signs) = SIGNS.get(level) else {
            return self.one();
        };
        let mut found = self.sides(level + 1)?;
        while signs.contains(&self.next()) {
            let sign = self.next();
            self.at += 1;
            let other = self.sides(level + 1)?;
            found = match sign {
                "||" | "&&" | "==" | "!=" | "<" | ">" | "<=" | ">=" => Kind::new("int"),
                // The type is the one of the left side.
                "<<" | ">>" => found.with(&Kind::new("int"))?,
                "+" | "-" if found.stars > 0 && other.stars == 0 => found,
                "+" if other.stars > 0 && found.stars == 0 => other,
                "-" if found.stars > 0 && other.stars > 0 => Kind::new("ptrdiff_t"),
                _ => found.with(&other)?,
            };
        }
        Some(found)
    }

    /// Whether a type is between the parenthesis that is here and the one that closes it. Then its type, and where it ends.
    fn cast(&self) -> Option<(Kind, usize)> {
        let mut depth = 0;
        let close = (self.at..self.words.len()).find(|&at| {
            match &*self.words[at].1 {
                "(" => depth += 1,
                ")" => depth -= 1,
                _ => {}
            }
            depth == 0
        })?;
        let inside: Vec<&str> = self.words[self.at + 1..close]
            .iter()
            .map(|(_, word, _)| &**word)
            .collect();
        let is_only_type =
            !inside.is_empty() && inside.iter().all(|word| is_word(word) || *word == "*");
        let first = inside.first()?;
        let is_known =
            NUMBERS.contains(first) || ["const", "struct", "union", "enum"].contains(first);
        // `(foo_t *)a`, and not `(a) * b`.
        let is_named =
            inside.last() == Some(&"*") || inside.len() == 1 && self.is_type(self.at + 1);
        if !is_only_type || !is_known && !is_named {
            return None;
        }
        let kind = declared(&format!("{} x_", inside.join(" ")), "x_")?.kind;
        Some((kind, close + 1))
    }

    /// Whether a word is a `typedef`.
    fn is_type(&self, at: usize) -> bool {
        let Some((word, ..)) = self.words.get(at) else {
            return false;
        };
        let found = hover(self.code, self.path, self.text, word.start);
        found.is_some_and(|found| {
            found
                .shown
                .iter()
                .all(|one| one.code.starts_with("typedef"))
        })
    }

    fn one(&mut self) -> Option<Kind> {
        let sign = self.next();
        match sign {
            "!" => {
                self.at += 1;
                self.one()?;
                return Some(Kind::new("int"));
            }
            "-" | "+" | "~" => {
                self.at += 1;
                return self.one()?.with(&Kind::new("int"));
            }
            "*" => {
                self.at += 1;
                return target(self.one()?);
            }
            "&" => {
                self.at += 1;
                let mut kind = self.one()?;
                kind.stars += 1;
                return Some(kind);
            }
            "sizeof" => {
                self.at += 1;
                if self.next() == "(" {
                    self.skip()?;
                } else {
                    self.one()?;
                }
                return Some(Kind::new("size_t"));
            }
            "(" => {
                if let Some((kind, end)) = self.cast() {
                    self.at = end;
                    // The value has to be understood too.
                    self.one()?;
                    return Some(kind);
                }
                self.at += 1;
                let kind = self.choice()?;
                self.take(")")?;
                return self.after(kind);
            }
            _ => {}
        }
        let (word, text, token) = self.words.get(self.at)?;
        self.at += 1;
        let kind = match token {
            TokenKind::String => Kind {
                base: "const char".into(),
                stars: 1,
            },
            TokenKind::Character => Kind::new("int"),
            TokenKind::Number => number(text)?,
            TokenKind::Word => return self.named(word.clone()),
            _ => return None,
        };
        self.after(kind)
    }

    /// Goes after the parenthesis that closes this one.
    fn skip(&mut self) -> Option<()> {
        let mut depth = 0;
        loop {
            match self.next() {
                "(" => depth += 1,
                ")" => depth -= 1,
                "" => return None,
                _ => {}
            }
            self.at += 1;
            if depth == 0 {
                return Some(());
            }
        }
    }

    fn named(&mut self, word: Range<usize>) -> Option<Kind> {
        let text = self.words[self.at - 1].1.as_str();
        match text {
            "NULL" | "nullptr" => return None,
            "true" | "false" => return Some(Kind::new("int")),
            "offsetof" => {
                self.skip()?;
                return Some(Kind::new("size_t"));
            }
            _ => {}
        }
        let found = hover(self.code, self.path, self.text, word.start)?;
        if found
            .shown
            .iter()
            .all(|one| one.code.starts_with("#define"))
        {
            // `#define LIMIT 10`
            let first = found.shown.first()?;
            let own = first
                .code
                .split_once(&found.name)
                .map(|(_, value)| value.to_owned());
            let value = first.becomes.clone().or(own)?;
            let value = value.trim().trim_matches(['(', ')']).to_owned();
            let is_number = value.starts_with(|one: char| one.is_ascii_digit());
            let is_one = found
                .shown
                .iter()
                .all(|one| one.becomes == found.shown[0].becomes);
            let kind = number(&value).filter(|_| is_number && is_one)?;
            return self.after(kind);
        }
        // `enum { A = 1 }`, and not `enum color a`.
        let is_value = |one: &Shown| one.code.starts_with("enum") && one.code.contains('{');
        if found.shown.iter().all(is_value) && self.next() != "(" {
            return Some(Kind::new("int"));
        }
        // The name of a type isn't a value.
        if found
            .shown
            .iter()
            .any(|one| one.code.starts_with("typedef"))
        {
            return None;
        }
        let own = declared_at(self.code, self.path, self.text, word)?;
        if own.is_strange {
            return None;
        }
        if own.is_function {
            if self.next() != "(" {
                return None;
            }
            self.skip()?;
            return self.after(own.kind);
        }
        let mut kind = own.kind;
        kind.stars += own.arrays.len().min(1);
        // `int a[2][3]` is not an `int **`.
        let is_taken = own.arrays.len() < 2;
        is_taken.then_some(())?;
        self.after(kind)
    }

    /// `[1]`, `.b`, `->b`: what follows a value.
    fn after(&mut self, mut kind: Kind) -> Option<Kind> {
        loop {
            match self.next() {
                "[" => {
                    let mut depth = 0;
                    loop {
                        match self.next() {
                            "[" => depth += 1,
                            "]" => depth -= 1,
                            "" => return None,
                            _ => {}
                        }
                        self.at += 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    kind = target(kind)?;
                }
                "." | "->" => {
                    let (word, ..) = self.words.get(self.at + 1)?.clone();
                    self.at += 2;
                    let own = declared_at(self.code, self.path, self.text, word)?;
                    if own.is_strange || own.is_function || own.arrays.len() > 1 {
                        return None;
                    }
                    kind = own.kind;
                    kind.stars += own.arrays.len();
                }
                // `a++` changes `a`.
                "++" | "--" | "(" => return None,
                _ => return Some(kind),
            }
        }
    }
}

/// `*a`. The type behind the name of a `typedef` isn't known.
fn target(mut kind: Kind) -> Option<Kind> {
    kind.stars = kind.stars.checked_sub(1)?;
    (!kind.is_void()).then_some(kind)
}

/// `10`, `0x10UL`, `1.5f`.
fn number(text: &str) -> Option<Kind> {
    let lower = text.to_ascii_lowercase();
    let is_hex = lower.starts_with("0x");
    if !is_hex && lower.contains(['.', 'e']) {
        return Some(Kind::new(if lower.ends_with('f') {
            "float"
        } else {
            "double"
        }));
    }
    let digits = lower.trim_end_matches(['u', 'l', 'z']);
    let suffix = &lower[digits.len()..];
    let value = match digits.strip_prefix("0x") {
        Some(hex) => i64::from_str_radix(hex, 16).ok()?,
        None => digits.replace('\'', "").parse::<i64>().ok()?,
    };
    let has_u = suffix.contains('u');
    let longs = suffix.matches('l').count();
    if longs == 0 && value > i64::from(i32::MAX) {
        return None;
    }
    let base = match (has_u, longs) {
        (false, 0) => "int",
        (true, 0) => "unsigned int",
        (false, 1) => "long",
        (true, 1) => "unsigned long",
        (false, _) => "long long",
        (true, _) => "unsigned long long",
    };
    Some(Kind::new(base))
}

/// The words of a part of a text.
pub fn words_in(
    source: &Source,
    tokens: &[Token],
    range: &Range<usize>,
) -> Vec<(Range<usize>, String, TokenKind)> {
    let first = tokens.partition_point(|token| token.start() < range.start);
    let own = tokens[first..]
        .iter()
        .take_while(|token| token.end() <= range.end);
    let own = own.filter(|token| token.kind.is_significant());
    own.map(|token| {
        let text = String::from_utf8_lossy(&source.text(token)).into_owned();
        (token.start()..token.end(), text, token.kind)
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declarations() {
        let read = |code: &str, name: &str| {
            let found = declared(code, name).unwrap();
            let mut text = found.kind.declare(name);
            text += &found.arrays.concat();
            text += if found.is_function { "()" } else { "" };
            text += if found.is_strange { " strange" } else { "" };
            format!("{text} | {}", found.text)
        };
        let expected = [
            (
                "static const char *a = \"b\"",
                "a",
                "const char *a | const char *a",
            ),
            (
                "long unsigned int a",
                "a",
                "unsigned long a | unsigned long a",
            ),
            (
                "struct queue a, *b[3], c",
                "b",
                "struct queue *b[3] | struct queue *b[3]",
            ),
            ("int a, b = f(1, 2), c", "c", "int c | int c"),
            (
                "extern size_t strlen (const char *__s) __THROW __attribute__ ((1))",
                "strlen",
                "size_t strlen() | size_t strlen(const char *__s)",
            ),
            (
                "API_EXPORT static inline foo_t *get(void)",
                "get",
                "foo_t *get() | foo_t *get(void)",
            ),
            (
                "int (*run)(struct a *b, int c)",
                "run",
                "int *run strange | int (*run)(struct a *b, int c)",
            ),
            ("unsigned a : 3", "a", "unsigned int a | unsigned int a"),
        ];
        for (code, name, found) in expected {
            assert_eq!(read(code, name), found, "{code}");
        }
        assert_eq!(declared("volatile int a", "a"), None);
    }

    #[test]
    fn numbers() {
        let read = |text: &str| number(text).map(|kind| kind.base);
        let all = ["1", "0x1fUL", "2u", "1.5", "1e3f", "3LL"].map(|text| read(text).unwrap());
        assert_eq!(
            all,
            [
                "int",
                "unsigned long",
                "unsigned int",
                "double",
                "float",
                "long long"
            ]
        );
        assert_eq!(read("0xffffffff"), None);
    }
}
