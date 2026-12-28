use crate::saved_enum;
use std::fmt;

/// Expressions nested deeper than this are not split: nobody writes them by hand.
const MAX_DEPTH: usize = 100;

/// What must be true for a part of a file to be compiled.
///
/// It holds where the `#if` is written: a macro can be defined or removed later in the file.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Condition {
    Always,
    Never,
    Defined(String),
    /// A test that is not split further, such as `VERSION >= 3`: true when it isn't 0.
    Test(String),
    Not(Box<Condition>),
    All(Vec<Condition>),
    Any(Vec<Condition>),
}

/// The macros that are only defined for assembly or C++.
const OTHER_LANGUAGES: [&str; 3] = ["__ASSEMBLER__", "__ASSEMBLY__", "__cplusplus"];

impl Condition {
    pub fn negated(self) -> Self {
        match self {
            Self::Always => Self::Never,
            Self::Never => Self::Always,
            Self::Not(inner) => *inner,
            other => Self::Not(Box::new(other)),
        }
    }

    pub(crate) fn is_opposite(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Not(inner), other) | (other, Self::Not(inner)) => **inner == *other,
            (Self::Always, Self::Never) | (Self::Never, Self::Always) => true,
            _ => false,
        }
    }

    /// True when all the parts are. A part written twice is kept once.
    pub fn all(parts: impl IntoIterator<Item = Condition>) -> Self {
        let mut kept = Vec::new();
        for part in parts {
            match part {
                Self::Always => {}
                Self::Never => return Self::Never,
                // Its parts are already different.
                Self::All(inner) if kept.is_empty() => kept = inner,
                Self::All(inner) => inner.into_iter().for_each(|part| add(&mut kept, part)),
                other => add(&mut kept, other),
            }
        }
        match kept.len() {
            0 => Self::Always,
            1 => kept.remove(0),
            _ => Self::All(kept),
        }
    }

    /// True when at least one part is. A part written twice is kept once.
    pub fn any(parts: impl IntoIterator<Item = Condition>) -> Self {
        let mut kept = Vec::new();
        for part in parts {
            match part {
                Self::Never => {}
                Self::Always => return Self::Always,
                Self::Any(inner) if kept.is_empty() => kept = inner,
                Self::Any(inner) => inner.into_iter().for_each(|part| add(&mut kept, part)),
                other => add(&mut kept, other),
            }
        }
        match kept.len() {
            0 => Self::Never,
            1 => kept.remove(0),
            _ => Self::Any(kept),
        }
    }

    /// The same condition without the tests of the macros whose name starts with `prefix`.
    pub(crate) fn without(&self, prefix: &str) -> Self {
        match self {
            Self::Defined(name) if name.starts_with(prefix) => Self::Always,
            Self::Not(inner) => match inner.without(prefix) {
                // The test was removed, not its result.
                Self::Always => Self::Always,
                inner => inner.negated(),
            },
            Self::All(parts) => Self::all(parts.iter().map(|part| part.without(prefix))),
            Self::Any(parts) => Self::any(parts.iter().map(|part| part.without(prefix))),
            other => other.clone(),
        }
    }

    /// The number of tests in it.
    pub(crate) fn size(&self) -> usize {
        match self {
            Self::Always | Self::Never | Self::Defined(_) | Self::Test(_) => 1,
            Self::Not(inner) => inner.size(),
            Self::All(parts) | Self::Any(parts) => parts.iter().map(Self::size).sum(),
        }
    }

    /// Whether it can only be true when one of these macros is defined.
    fn needs_defined(&self, names: &[&str]) -> bool {
        match self {
            Self::Defined(name) | Self::Test(name) => names.contains(&name.as_str()),
            Self::All(parts) => parts.iter().any(|part| part.needs_defined(names)),
            Self::Any(parts) => parts.iter().all(|part| part.needs_defined(names)),
            _ => false,
        }
    }

    /// `__ASSEMBLER__` comes from the compilers. `__ASSEMBLY__` is an older habit, common in
    /// kernels.
    pub(crate) fn needs_assembler(&self) -> bool {
        self.needs_defined(&["__ASSEMBLER__", "__ASSEMBLY__"])
    }

    /// Whether a C compiler never reads what depends on it: it is assembly or C++.
    pub(crate) fn needs_other_language(&self) -> bool {
        self.needs_defined(&OTHER_LANGUAGES)
    }

    /// The same condition for a C compiler, which never defines `__cplusplus` nor `__ASSEMBLER__`.
    /// `Never` when only another language reads what depends on it.
    pub fn for_c(&self) -> Self {
        match self {
            Self::Defined(name) if OTHER_LANGUAGES.contains(&name.as_str()) => Self::Never,
            Self::Test(text) => {
                let mut words = text.split(' ');
                if !OTHER_LANGUAGES.contains(&words.next().unwrap_or_default()) {
                    return self.clone();
                }
                // A macro that is not defined is 0.
                match (words.next(), words.next(), words.next()) {
                    (None | Some("==" | ">" | ">="), _, None) => Self::Never,
                    (Some("!=" | "<" | "<="), _, None) => Self::Always,
                    _ => self.clone(),
                }
            }
            Self::Not(inner) => inner.for_c().negated(),
            Self::All(parts) => Self::all(parts.iter().map(Self::for_c)),
            Self::Any(parts) => Self::any(parts.iter().map(Self::for_c)),
            other => other.clone(),
        }
    }

    /// Reads the expression of an `#if`, given as the text of its tokens without the spaces.
    /// `None` when it can't be a valid expression.
    pub(crate) fn parse(tokens: &[String]) -> Option<Self> {
        if tokens.is_empty() || !is_balanced(tokens) {
            return None;
        }
        if depth(tokens) > MAX_DEPTH {
            return Some(Self::Test(join(tokens)));
        }
        Self::parse_part(tokens)
    }

    fn parse_part(tokens: &[String]) -> Option<Self> {
        if tokens.is_empty() {
            return None;
        }
        // These bind less than `||`, so the expression can't be split.
        if !split(tokens, "?").1.is_empty() || !split(tokens, ",").1.is_empty() {
            return Some(Self::Test(join(tokens)));
        }
        let parse_parts = |operator| {
            let (first, others) = split(tokens, operator);
            if others.is_empty() {
                return None;
            }
            Some(
                std::iter::once(first)
                    .chain(others)
                    .map(Self::parse_part)
                    .collect::<Option<Vec<_>>>(),
            )
        };
        if let Some(parts) = parse_parts("||") {
            return parts.map(Self::any);
        }
        if let Some(parts) = parse_parts("&&") {
            return parts.map(Self::all);
        }
        if tokens[0] == "!" && is_single_operand(&tokens[1..]) {
            return Self::parse_part(&tokens[1..]).map(Self::negated);
        }
        if tokens[0] == "(" && group_end(tokens) == tokens.len() {
            return Self::parse_part(&tokens[1..tokens.len() - 1]);
        }
        let texts: Vec<_> = tokens.iter().map(String::as_str).collect();
        Some(match texts.as_slice() {
            ["defined", name] | ["defined", "(", name, ")"] => Self::Defined(name.to_string()),
            [number] if is_zero(number) => Self::Never,
            [number] if number.bytes().all(|byte| byte.is_ascii_digit()) => Self::Always,
            _ => Self::Test(join(tokens)),
        })
    }
}

fn add(kept: &mut Vec<Condition>, part: Condition) {
    if !kept.contains(&part) {
        kept.push(part);
    }
}

fn is_zero(number: &str) -> bool {
    let number = number.trim_end_matches(['u', 'U', 'l', 'L']);
    let digits = number
        .strip_prefix("0x")
        .or(number.strip_prefix("0X"))
        .unwrap_or(number);
    !digits.is_empty() && digits.bytes().all(|byte| byte == b'0')
}

fn is_balanced(tokens: &[String]) -> bool {
    let mut depth = 0i32;
    for token in tokens {
        depth += depth_change(token);
        if depth < 0 {
            return false;
        }
    }
    depth == 0
}

/// The deepest nesting of parentheses and `!`.
fn depth(tokens: &[String]) -> usize {
    let (mut open, mut refusals, mut deepest) = (0, 0, 0);
    for token in tokens {
        open += depth_change(token);
        refusals = if token == "!" { refusals + 1 } else { 0 };
        deepest = deepest.max(open + refusals);
    }
    deepest as usize
}

fn depth_change(token: &str) -> i32 {
    match token {
        "(" => 1,
        ")" => -1,
        _ => 0,
    }
}

/// Cuts at each `operator` that is outside parentheses: the first part, then the others.
fn split<'t>(tokens: &'t [String], operator: &str) -> (&'t [String], Vec<&'t [String]>) {
    let mut parts = Vec::new();
    let (mut depth, mut start) = (0, 0);
    for (at, token) in tokens.iter().enumerate() {
        depth += depth_change(token);
        if depth == 0 && token == operator {
            parts.push(&tokens[start..at]);
            start = at + 1;
        }
    }
    parts.push(&tokens[start..]);
    let first = parts.remove(0);
    (first, parts)
}

/// The index after the parenthesis that closes the one at the start.
fn group_end(tokens: &[String]) -> usize {
    let mut depth = 0;
    for (at, token) in tokens.iter().enumerate() {
        depth += depth_change(token);
        if depth == 0 {
            return at + 1;
        }
    }
    tokens.len()
}

/// Whether a `!` written before `tokens` applies to all of them: true for `!defined(A)`, but not
/// for `!A == 1`, which means `(!A) == 1`.
fn is_single_operand(tokens: &[String]) -> bool {
    match tokens {
        [] => false,
        [_] => true,
        [first, rest @ ..] if first == "!" => is_single_operand(rest),
        [first, ..] if first == "(" => group_end(tokens) == tokens.len(),
        [first, _] if first == "defined" => true,
        [name, open, ..] if open == "(" && is_name(name) => {
            group_end(&tokens[1..]) == tokens.len() - 1
        }
        _ => false,
    }
}

fn is_name(token: &str) -> bool {
    token
        .chars()
        .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

/// Writes tokens always the same way, whatever the spaces in the file.
fn join(tokens: &[String]) -> String {
    let mut text = String::new();
    let mut previous = "(";
    for token in tokens {
        let call = token == "(" && is_name(previous);
        let glued = matches!(previous, "(" | "!" | "~") || matches!(token.as_str(), ")" | ",");
        if !glued && !call {
            text.push(' ');
        }
        text.push_str(token);
        previous = token;
    }
    text
}

impl fmt::Display for Condition {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let list = |f: &mut fmt::Formatter, parts: &[Condition], operator: &str| {
            for (at, part) in parts.iter().enumerate() {
                if at > 0 {
                    write!(f, " {operator} ")?;
                }
                match part {
                    Self::Any(_) | Self::All(_) => write!(f, "({part})")?,
                    Self::Test(test) if test.contains(['?', ',']) => write!(f, "({part})")?,
                    _ => write!(f, "{part}")?,
                }
            }
            Ok(())
        };
        match self {
            Self::Always => f.write_str("always"),
            Self::Never => f.write_str("never"),
            Self::Defined(name) => write!(f, "defined({name})"),
            Self::Test(test) => f.write_str(test),
            Self::Not(inner) => match &**inner {
                Self::Defined(_) => write!(f, "!{inner}"),
                Self::Test(test) if is_name(test) => write!(f, "!{inner}"),
                _ => write!(f, "!({inner})"),
            },
            Self::All(parts) => list(f, parts, "&&"),
            Self::Any(parts) => list(f, parts, "||"),
        }
    }
}

saved_enum!(Condition {
    Always = 0,
    Never = 1,
    Defined(name) = 2,
    Test(text) = 3,
    Not(inner) = 4,
    All(list) = 5,
    Any(list) = 6,
});
