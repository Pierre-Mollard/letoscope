//! `f(a + 1)` becomes `int extracted = a + 1; f(extracted)`.

use std::ops::Range;

use c_parser::{Source, TokenKind};

use super::kinds::Reader;
use super::{Extracted, Selected, has_comment};
use crate::Code;

/// Puts the selected expression in a new variable, just before its statement. `None` when its type isn't clear, or when the program could
/// do something else.
pub fn extract_variable(
    code: &Code,
    path: &str,
    text: &[u8],
    selected: Range<usize>,
) -> Option<Extracted> {
    let own = Selected::new(code, path, text, selected)?;
    let range = own.range.clone();
    if !own.is_closed(range.clone())
        || own.has_directive(range.clone())
        || own.is_strange(range.clone())
        || !own.is_expression()
    {
        return None;
    }
    let statement = own.statement(range.start);
    if !own.can_go_before(statement) || !own.is_always_read(statement) || own.is_constant() {
        return None;
    }
    let words = &own.words[range.clone()];
    let kind = Reader::new(code, path, text, words).read()?;
    // An array of structures would be copied.
    let is_large =
        kind.stars == 0 && (kind.base.contains("struct ") || kind.base.contains("union "));
    if is_large || own.is_hidden(&kind) {
        return None;
    }
    // In a list of values, a string can be the content of an array.
    let is_text = words.iter().all(|(_, _, kind)| *kind == TokenKind::String);
    if is_text
        && own
            .bracket(range.start)
            .is_some_and(|open| own.word(open) == "{")
    {
        return None;
    }
    let name = own.free_name();
    let selected = words[0].0.start..words[words.len() - 1].0.end;
    let source = Source::of_file(path, text);
    if has_comment(&source.tokens(), &selected) {
        return None;
    }
    let value = String::from_utf8_lossy(&text[selected.clone()]).into_owned();
    let at = own.words[statement].0.start;
    let declared = kind.declare(&name);
    let line = format!(
        "{declared} = {};\n{}",
        without_parentheses(&value),
        own.indent(at)
    );
    // `f((a + 1))`: the parentheses that are around it are not needed any more, but they do no harm.
    Some(Extracted {
        at: at + declared.len() - name.len(),
        edits: vec![(at..at, line), (selected, name.clone())],
        name,
    })
}

/// `(a + 1)` is only `a + 1`.
fn without_parentheses(value: &str) -> &str {
    let Some(inside) = value
        .strip_prefix('(')
        .and_then(|value| value.strip_suffix(')'))
    else {
        return value;
    };
    let mut depth = 0i32;
    let is_one = inside.chars().all(|one| {
        depth += match one {
            '(' => 1,
            ')' => -1,
            _ => 0,
        };
        depth >= 0
    });
    if is_one { inside.trim() } else { value }
}

/// How strongly a sign holds what is around it.
pub(super) fn strength(sign: &str) -> Option<u32> {
    Some(match sign {
        "," => 0,
        "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "&=" | "|=" | "^=" | "<<=" | ">>=" => 1,
        "?" | ":" => 2,
        "||" => 3,
        "&&" => 4,
        "|" => 5,
        "^" => 6,
        "&" => 7,
        "==" | "!=" => 8,
        "<" | ">" | "<=" | ">=" => 9,
        "<<" | ">>" => 10,
        "+" | "-" => 11,
        "*" | "/" | "%" => 12,
        _ => return None,
    })
}

impl Selected<'_, '_> {
    fn is_after_value(&self, at: usize) -> bool {
        at.checked_sub(1).is_some_and(|before| {
            let word = self.word(before);
            let is_name = word.starts_with(|one: char| {
                one.is_alphanumeric() || one == '_' || one == '"' || one == '\''
            });
            matches!(word, ")" | "]")
                || is_name && !matches!(word, "return" | "case" | "sizeof" | "else" | "do")
        })
    }

    /// Whether the words are a whole value: `b + c` in `a * b + c` isn't one, nor `f` in `f(a)`.
    fn is_expression(&self) -> bool {
        let range = self.range.clone();
        // `(a)` in `f(a)`, or `- b` in `a - b`.
        let first = self.word(range.start);
        if self.is_after_value(range.start) || matches!(first, ")" | "]" | "." | "->") {
            return false;
        }
        // The sign that holds the least inside it.
        let mut weakest = u32::MAX;
        let mut depth = 0;
        for at in range.clone() {
            match self.word(at) {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => depth -= 1,
                ";" | "=" | "++" | "--" => return false,
                word if depth == 0 => {
                    let is_sign = at > range.start && self.is_after_value(at);
                    let is_two_sided = !matches!(word, "*" | "&" | "-" | "+") || is_sign;
                    if let Some(strength) = strength(word).filter(|_| is_two_sided) {
                        if strength < 2 {
                            return false;
                        }
                        weakest = weakest.min(strength);
                    }
                }
                word if strength(word) == Some(1) => return false,
                _ => {}
            }
        }
        let (before, after) = (range.start.wrapping_sub(1), range.end);
        let before_word = self.word(before);
        // A unary sign before it, or a cast, holds more than anything inside.
        let has_unary = matches!(before_word, "!" | "~" | "++" | "--")
            || matches!(before_word, "*" | "&" | "-" | "+") && !self.is_after_value(before);
        if has_unary && (weakest != u32::MAX || matches!(before_word, "&" | "++" | "--")) {
            return false;
        }
        let holds = |sign: &str| strength(sign).is_some_and(|other| other > weakest);
        // `a - (b - c)` can't lose its parentheses: with the same strength, only the left side can go.
        let holds_before = strength(before_word).is_some_and(|other| other >= weakest && other > 2);
        if holds_before && !has_unary
            || holds(self.word(after)) && !matches!(self.word(after), "," | ":")
        {
            return false;
        }
        // `.b` or `b` in `a.b`, the name of a function, `a` in `a[1] = 2` or in `a++`.
        let after = self.word(after);
        let is_name_of = matches!(
            before_word,
            "." | "->" | "goto" | "struct" | "union" | "enum"
        );
        let is_changed =
            strength(after) == Some(1) || matches!(after, "++" | "--" | "(" | "[" | "." | "->");
        let is_type = self.word(range.start) == ")";
        // The end of a cast: `(int)a`, with `a` selected, is a value.
        !is_name_of && !is_changed && !is_type && after != "{" && !self.is_declaration()
    }

    /// Whether a name is being declared in the words: `int a = 1`, `int b, *a`, or `int a[2]`.
    fn is_declaration(&self) -> bool {
        self.range.clone().any(|at| self.is_declared_at(at))
    }

    fn is_declared_at(&self, at: usize) -> bool {
        let start = self.words[at].0.start;
        self.declared(at)
            .is_some_and(|places| places.contains(&start))
    }

    /// Whether only a constant can be there: the size of an array, or its place in a list.
    fn is_constant(&self) -> bool {
        let mut at = self.range.start;
        while let Some(open) = self.bracket(at) {
            at = open;
            if self.word(open) != "[" {
                continue;
            }
            let mut before = open.wrapping_sub(1);
            while self.word(before) == "]" {
                match self.pair(before) {
                    Some(open) => before = open.wrapping_sub(1),
                    None => return true,
                }
            }
            if matches!(self.word(before), "{" | ",")
                || before < self.words.len() && self.is_declared_at(before)
            {
                return true;
            }
        }
        false
    }

    /// Whether a new statement can be written before this one.
    fn can_go_before(&self, statement: usize) -> bool {
        // `if (a) f(b);` would need braces. After a label, only a statement can follow.
        if !matches!(self.before(statement), ";" | "{" | "}") {
            return false;
        }
        // `enum { A = 1 }`, or `struct a { int b; }`.
        let open = statement - 1;
        let is_type = self.word(open) == "{" && {
            let before = open.checked_sub(1).map_or("", |at| self.word(at));
            let is_name = before.starts_with(|one: char| one.is_alphabetic() || one == '_');
            is_name && !matches!(before, "else" | "do")
        };
        if is_type {
            return false;
        }
        // It would be read once for each turn, or before the test.
        let first = self.word(statement);
        if matches!(
            first,
            "for"
                | "while"
                | "do"
                | "case"
                | "default"
                | "static"
                | "extern"
                | "typedef"
                | "else"
                | "_Static_assert"
                | "static_assert"
        ) {
            return false;
        }
        // `int a = 1, b = a + 1;`
        let mut names = (self.range.clone())
            .filter_map(|at| self.declared(at))
            .flatten();
        let end = self.words[self.range.start].0.start;
        let start = self.words[statement].0.start;
        !names.any(|&place| (start..end).contains(&place))
            && !self.has_directive(statement..self.range.start)
    }

    /// Whether the value is always read by its statement, and before anything that can change it. `a && a->b` reads `a->b` only when
    /// `a` is there.
    fn is_always_read(&self, statement: usize) -> bool {
        let mut at = self.range.start;
        while at > statement {
            at -= 1;
            match self.word(at) {
                ")" | "]" | "}" => match self.pair(at) {
                    Some(open) => at = open,
                    None => return false,
                },
                "&&" | "||" | "?" | "," if self.is_sequence(at) => return false,
                // It is the size of the value, and not the value.
                "sizeof" | "typeof" | "__typeof__" | "_Alignof" | "alignof" | "__alignof__"
                | "offsetof" => return false,
                "(" => {
                    let before = at.checked_sub(1).map_or("", |before| self.word(before));
                    // A macro can do anything with its arguments.
                    let is_name = before.starts_with(|one: char| one.is_alphabetic() || one == '_');
                    if is_name
                        && !matches!(before, "if" | "switch" | "return" | "while")
                        && self.is_macro(at - 1)
                    {
                        return false;
                    }
                    if matches!(before, "for" | "while") {
                        return false;
                    }
                }
                _ => {}
            }
        }
        // In `if (a) ... else if (b)`, nothing can be written before the second one.
        self.before(statement) != "else"
    }

    /// `a, b` is one value, and `f(a, b)` two of them.
    fn is_sequence(&self, at: usize) -> bool {
        if self.word(at) != "," {
            return true;
        }
        let mut open = at;
        while open > 0 {
            open -= 1;
            match self.word(open) {
                ")" | "]" | "}" => match self.pair(open) {
                    Some(before) => open = before,
                    None => return true,
                },
                "(" => {
                    let before = open.checked_sub(1).map_or("", |before| self.word(before));
                    let is_call = before
                        .starts_with(|one: char| one.is_alphanumeric() || one == '_')
                        || matches!(before, ")" | "]");
                    return !is_call
                        || matches!(before, "if" | "while" | "for" | "switch" | "return");
                }
                "[" | "{" => return false,
                ";" => break,
                _ => {}
            }
        }
        // `int a = 1, b = c;`
        false
    }

    /// Whether the name at a word is the one of a macro, somewhere in the project or in the system.
    pub(super) fn is_macro(&self, at: usize) -> bool {
        let (word, name, _) = &self.words[at];
        if self.declared(at).is_some() {
            return false;
        }
        let project = self.code.project;
        let has_macro = |project: &c_linker::Project| {
            let places = project
                .find_name(name)
                .map_or(&[][..], |name| project.declared_as(name));
            places
                .iter()
                .any(|&place| project.declared(place).kind == c_linker::Kind::Macro)
        };
        let _ = word;
        has_macro(project)
            || self
                .code
                .system
                .is_some_and(|system| has_macro(system.project))
    }
}
