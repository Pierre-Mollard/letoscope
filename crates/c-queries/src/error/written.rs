//! What is wrong in the words themselves: a number that isn't one, a structure with the same field twice, a macro that is
//! defined twice or that gets too many arguments.

use std::collections::HashMap;
use std::ops::Range;

use c_linker::{Kind, LinkKind, Place, View};
use c_parser::{Condition, DirectiveKind, Directives, Include, Macro, Source, TokenKind, UseKind};

use super::names::Names;
use super::{Diagnostic, DiagnosticKind, Fix, with_condition};
use crate::highlight::Words;

/// The words of a file, for all these checks.
pub struct Written<'n, 'c, 'p, 't> {
    names: &'n Names<'c, 'p, 't>,
    words: Words<'n, 't>,
    directives: &'n Directives,
    source: &'n Source<'t>,
}

/// A macro, its line, and the side of the `#if` where it is.
type Defined<'m> = (&'m Macro, Range<usize>, Option<c_parser::BranchId>);

/// `short` has 16 bits...
const SIZES: [(&str, u64); 4] = [("char", 8), ("short", 16), ("int", 32), ("long", 64)];

impl<'n, 'c, 'p, 't> Written<'n, 'c, 'p, 't> {
    pub fn new(
        names: &'n Names<'c, 'p, 't>,
        source: &'n Source<'t>,
        directives: &'n Directives,
    ) -> Self {
        Self {
            names,
            words: Words::new(source),
            directives,
            source,
        }
    }

    fn raw(&self, at: usize) -> &'t [u8] {
        self.words
            .list
            .get(at)
            .map_or(b"", |token| &self.names.text[token.start()..token.end()])
    }

    fn place(&self, at: usize) -> Range<usize> {
        self.words.list[at].start()..self.words.list[at].end()
    }

    fn string(&self, at: usize) -> String {
        String::from_utf8_lossy(self.raw(at)).into_owned()
    }

    fn is(&self, at: usize, texts: &[&str]) -> bool {
        self.words.is(at, texts)
    }

    /// A word that isn't one of C.
    fn is_name(&self, at: usize) -> bool {
        let token = self.words.list.get(at);
        token.is_some_and(|token| token.kind == TokenKind::Word)
    }

    fn when(&self, at: usize) -> &Condition {
        self.names.project().condition_at(self.names.file, at)
    }

    fn found(
        &self,
        range: Range<usize>,
        kind: DiagnosticKind,
        message: String,
        other: Option<(Range<usize>, String)>,
    ) -> Diagnostic {
        let when = self.when(range.start);
        Diagnostic {
            range,
            kind,
            message: with_condition(message, when),
            is_always: *when == Condition::Always,
            other,
            fix: None,
        }
    }

    /// All of them, without what is in an `#if 0`.
    pub fn all(&self) -> Vec<Diagnostic> {
        let path = self.names.project().file(self.names.file).path();
        if crate::ways::is_other_language(path, self.names.text) {
            return Vec::new();
        }
        let mut found = [
            self.numbers(),
            self.structures_that_are_wrong(),
            self.given_twice(),
            self.macros_defined_twice(),
            self.lines_that_are_wrong(),
            self.arguments_of_macros(),
            self.without_tag(),
        ]
        .concat();
        found.retain(|one| *self.when(one.range.start) != Condition::Never);
        found
    }

    /// `089`, `0xZZ`, `1.2.3`, and `''`.
    fn numbers(&self) -> Vec<Diagnostic> {
        let list = self.words.list.iter().enumerate();
        let found = list.filter_map(|(at, token)| {
            let text = self.raw(at);
            let message = match token.kind {
                TokenKind::Number => wrong_number(text)?,
                TokenKind::Character if matches!(text, b"''" | b"L''" | b"u''" | b"U''") => {
                    "a letter is missing between these".to_owned()
                }
                _ => return None,
            };
            // `DATE(08, 09)`: a macro can join it with something else.
            let place = self.place(at);
            let is_joined = self.names.is_in_macro_call(place.start) || self.is_in_assembly(at);
            (!is_joined).then(|| self.found(place, DiagnosticKind::Syntax, message, None))
        });
        found.collect()
    }

    /// `__asm { mov eax, 0ffh }`
    fn is_in_assembly(&self, at: usize) -> bool {
        const FAR: usize = 400;
        // `__builtin_available(macOS 10.13.4, *)`
        const WORDS: [&str; 5] = ["__asm", "_asm", "asm", "__asm__", "__builtin_available"];
        (at.saturating_sub(FAR)..at).any(|at| self.is(at, &WORDS))
    }

    /// The content of each structure: its tag, and its words.
    fn structures(&self) -> Vec<(Option<usize>, Range<usize>)> {
        let mut found = Vec::new();
        for at in 0..self.words.list.len() {
            if !self.is(at, &["struct", "union"]) {
                continue;
            }
            let name = Some(at + 1).filter(|&name| self.is_name(name));
            let open = name.unwrap_or(at) + 1;
            if self.is(open, &["{"]) {
                let end = self.words.after_bracket(open).saturating_sub(1);
                found.push((name, open + 1..end.max(open + 1)));
            }
        }
        found
    }

    /// The same field twice, one that contains itself, one with more bits than its type...
    fn structures_that_are_wrong(&self) -> Vec<Diagnostic> {
        let mut found = Vec::new();
        for (tag, inside) in self.structures() {
            let mut first: HashMap<&[u8], Vec<usize>> = HashMap::new();
            let mut start = inside.start;
            let mut at = inside.start;
            while at < inside.end {
                if self.is(at, &["(", "[", "{"]) {
                    at = self.words.after_bracket(at);
                    continue;
                }
                if self.is(at, &[";"]) {
                    self.field(tag, start..at, &mut found);
                    start = at + 1;
                }
                // `int a PACKED;`
                let name = self.raw(at);
                let is_loud = !name.iter().any(u8::is_ascii_lowercase) || name.starts_with(b"_");
                let is_after = at > start
                    && (self.is(at - 1, &["}"]) || at > start + 1 && self.is_name(at - 1));
                let is_attribute = is_loud && is_after;
                let is_field = self.is_name(at)
                    && !is_attribute
                    && at > start
                    && self.is(at + 1, &[";", ",", "[", ":"])
                    && (self.is_name(at - 1) || self.is(at - 1, &["*", "}", ","]))
                    // `struct a;`, and `unsigned int : 4;`
                    && !self.is(at - 1, &["struct", "union", "enum"])
                    && !self.is(at, &["int", "char", "short", "long", "unsigned", "signed"]);
                if is_field {
                    let others = first.entry(self.raw(at)).or_default();
                    let when = self.when(self.place(at).start);
                    let same = others.iter().find(|&&other| {
                        self.when(self.place(other).start) == when
                            // Two sides that have the same test are not the same side.
                            && self.is_same_side(other, at)
                    });
                    if let Some(&same) = same {
                        let message = format!("the field `{}` is already there", self.string(at));
                        let other = Some((self.place(same), "the first one is here".to_owned()));
                        let kind = DiagnosticKind::Repeated;
                        found.push(self.found(self.place(at), kind, message, other));
                    }
                    others.push(at);
                }
                at += 1;
            }
        }
        found
    }

    /// Whether two words are in the same branch of the `#if`s.
    fn is_same_side(&self, one: usize, other: usize) -> bool {
        let branch = |at: usize| self.directives.branch_at(self.place(at).start);
        branch(one) == branch(other)
    }

    /// One field, without its `;`.
    fn field(&self, tag: Option<usize>, range: Range<usize>, found: &mut Vec<Diagnostic>) {
        let wrong = DiagnosticKind::WrongDeclaration;
        let is_plain = |at: usize| !self.is(at, &["(", "{", "["]);
        if !range.clone().all(is_plain) {
            return;
        }
        if let Some(tag) = tag
            && self.is(range.start, &["struct", "union"])
            && self.raw(range.start + 1) == self.raw(tag)
            && range.len() == 3
            && self.is_name(range.start + 2)
        {
            let name = self.string(tag);
            let message = format!("`{name}` can't contain itself: a pointer to it can be there");
            found.push(self.found(self.place(range.start + 1), wrong, message, None));
        }
        if let Some(at) = range.clone().find(|&at| self.is(at, &["="])) {
            let message = "a field of a structure can't have a value here".to_owned();
            found.push(self.found(self.place(at), wrong, message, None));
        }
        let Some(mark) = range.clone().find(|&at| self.is(at, &[":"])) else {
            return;
        };
        let bits = std::str::from_utf8(self.raw(mark + 1)).ok();
        let bits = bits.and_then(|text| text.parse::<u64>().ok());
        let words = range.start..mark.saturating_sub(1).max(range.start);
        let is_number = |at: usize| {
            self.is(at, &["unsigned", "signed", "const", "volatile"])
                || SIZES.iter().any(|(name, _)| self.is(at, &[name]))
        };
        if mark + 2 != range.end || words.is_empty() || !words.clone().all(is_number) {
            return;
        }
        let of = |at: usize| SIZES.iter().find(|(name, _)| self.is(at, &[name]));
        let sizes = words.filter_map(of).map(|(_, size)| *size);
        let largest = match sizes.clone().find(|size| *size < 32) {
            Some(small) => small,
            None => sizes.max().unwrap_or(32),
        };
        if let Some(bits) = bits.filter(|bits| *bits > largest) {
            let message = format!("this field has {bits} bits, and its type only has {largest}");
            found.push(self.found(self.place(mark + 1), wrong, message, None));
        }
    }

    /// `{ .a = 1, .a = 2 }`
    fn given_twice(&self) -> Vec<Diagnostic> {
        let mut found = Vec::new();
        // For each open bracket, the fields that have a value.
        let mut open: Vec<HashMap<&[u8], usize>> = Vec::new();
        for at in 0..self.words.list.len() {
            if self.is(at, &["(", "[", "{"]) {
                open.push(HashMap::new());
            } else if self.is(at, &[")", "]", "}"]) {
                open.pop();
            } else if self.is(at, &["."])
                && self.is(at.wrapping_sub(1), &["{", ","])
                && self.is_name(at + 1)
                && self.is(at + 2, &["="])
                && let Some(list) = open.last_mut()
            {
                let name = self.raw(at + 1);
                let Some(&first) = list.get(name) else {
                    list.insert(name, at + 1);
                    continue;
                };
                if self.is_same_side(first, at + 1) {
                    let message = format!(
                        "`{}` already has a value in this list: this one replaces it",
                        self.string(at + 1)
                    );
                    let other = Some((self.place(first), "the first one is here".to_owned()));
                    let kind = DiagnosticKind::GivenTwice;
                    found.push(self.found(self.place(at + 1), kind, message, other));
                }
            }
        }
        found
    }

    /// The macros that the file defines twice, with something else.
    fn macros_defined_twice(&self) -> Vec<Diagnostic> {
        let tokens = self.source.tokens();
        let body = |one: &Macro, line: Range<usize>| -> Vec<&[u8]> {
            let inside = tokens.iter();
            let inside = inside.skip_while(|token| token.start() < one.name.end());
            let inside = inside.take_while(|token| token.start() < line.end);
            let inside = inside.filter(|token| token.kind.is_significant());
            inside
                .map(|token| &self.names.text[token.start()..token.end()])
                .collect()
        };
        let mut last: HashMap<&[u8], Defined> = HashMap::new();
        let mut found = Vec::new();
        for line in &self.directives.list {
            match &line.kind {
                DirectiveKind::Undef(name) => {
                    last.remove(&self.names.text[name.start()..name.end()]);
                }
                // `#define T int`, `#include "sort.h"`, `#define T long`: the other file can remove it.
                DirectiveKind::Include(_) => last.clear(),
                DirectiveKind::Define(one) => {
                    let name = &self.names.text[one.name.start()..one.name.end()];
                    let range = line.start..line.end;
                    if let Some((first, place, branch)) = last.get(name)
                        && *branch == line.branch
                        && body(first, place.clone()) != body(one, range.clone())
                    {
                        let shown = String::from_utf8_lossy(name);
                        let message =
                            format!("the macro `{shown}` is already defined, as something else");
                        let first = first.name.start()..first.name.end();
                        let other = Some((first, "the first one is here".to_owned()));
                        let kind = DiagnosticKind::MacroRedefined;
                        let word = one.name.start()..one.name.end();
                        found.push(self.found(word, kind, message, other));
                    }
                    last.insert(name, (one, range, line.branch));
                }
                _ => {}
            }
        }
        found
    }

    /// `#y`, in a macro that has no parameter `y`, and `#include a.h`.
    fn lines_that_are_wrong(&self) -> Vec<Diagnostic> {
        let tokens = self.source.tokens();
        let mut found = Vec::new();
        for line in &self.directives.list {
            // `#include stdio.h`
            if let DirectiveKind::Include(Include::Computed(range)) = &line.kind
                && let Some(inside) = tokens.get(range.clone())
                && let [first, second, ..] = inside
                && first.kind == TokenKind::Word
                && self.names.text[second.start()..second.end()] == *b"."
            {
                let message =
                    "the name of this file needs `\"` or `<` and `>` around it".to_owned();
                let range = first.start()..line.end;
                found.push(self.found(range, DiagnosticKind::Syntax, message, None));
            }
            let DirectiveKind::Define(one) = &line.kind else {
                continue;
            };
            let Some(parameters) = &one.parameters else {
                continue;
            };
            let text = |token: &c_parser::Token| &self.names.text[token.start()..token.end()];
            let names: Vec<&[u8]> = parameters.iter().map(text).collect();
            let inside = tokens.get(one.body.clone()).unwrap_or_default();
            let inside: Vec<_> = inside
                .iter()
                .filter(|token| token.kind.is_significant())
                .collect();
            for pair in inside.windows(2) {
                let name = text(pair[1]);
                let is_known = names.contains(&name)
                    || matches!(name, b"__VA_ARGS__" | b"__VA_OPT__" | b"@")
                    || one.variadic && parameters.is_empty();
                if text(pair[0]) == b"#" && !is_known {
                    let message = "`#` needs the name of a parameter of the macro".to_owned();
                    let range = pair[0].start()..pair[1].end();
                    found.push(self.found(range, DiagnosticKind::Syntax, message, None));
                }
            }
        }
        found
    }

    /// The calls of a macro with too few or too many arguments.
    fn arguments_of_macros(&self) -> Vec<Diagnostic> {
        let project = self.names.project();
        let view = View::new(project, self.names.file);
        let mut counts = HashMap::new();
        let mut found = Vec::new();
        for used in view.file().uses() {
            if used.kind != UseKind::Call || used.is_in_macro() || used.is_local() {
                continue;
            }
            let count = counts.entry(used.name()).or_insert_with(|| {
                // `#undef fopen`, then the function.
                let name = project.name(used.name()).as_bytes();
                let is_removed = self.directives.list.iter().any(|line| {
                    matches!(&line.kind, DirectiveKind::Undef(one)
                        if self.names.text[one.start()..one.end()] == *name)
                });
                if is_removed {
                    return None;
                }
                let links = view.links(used)?;
                // A name can have another definition on another side.
                let all = project.declared_as(used.name()).iter().copied();
                let seen: Vec<Place> = links.list.iter().map(|link| link.place).collect();
                // `#define getpgrp() getpgrp(0)`, for the computers that need it.
                let is_seen = |place: &Place| project.sees(self.names.file, place.file);
                let is_usual = self.names.is_function_of_system(project.name(used.name()));
                if is_usual || links.kind == LinkKind::CantTell || !seen.iter().all(is_seen) {
                    return None;
                }
                let mut counts = all.map(|place| self.parameters_of(place));
                let first = counts.next()??;
                (!seen.is_empty() && counts.all(|one| one == Some(first))).then_some(first)
            });
            let Some((wanted, is_open)) = *count else {
                continue;
            };
            let list = &self.words.list;
            let Ok(at) = list.binary_search_by_key(&used.start(), |token| token.start()) else {
                continue;
            };
            let Some(given) = super::names::count_arguments(self.source, &list[at + 1..]) else {
                continue;
            };
            // Each side of an `#if` can give its own argument.
            let end = self.words.after_bracket(at + 1);
            let end = list.get(end).map_or(usize::MAX, |token| token.start());
            let mut lines = self.directives.list.iter();
            if lines.any(|line| (used.start()..end).contains(&line.start)) {
                continue;
            }
            let is_right = match is_open {
                // `LOG("a")` for `LOG(format, ...)`.
                true => given + 1 >= wanted,
                // `EMPTY()` gives one argument, that is empty.
                false => given == wanted || given == 0 && wanted == 1,
            };
            // `F(A)`, when `A` is `1, 2`, in something that another macro reads first.
            if is_right || self.names.is_in_macro_call(used.start()) {
                continue;
            }
            let name = project.name(used.name());
            let count = match wanted {
                1 => "1 argument".to_owned(),
                _ => format!("{wanted} arguments"),
            };
            let message = format!("the macro `{name}` takes {count}, and not {given}");
            found.push(self.found(used.word(), DiagnosticKind::Arguments, message, None));
        }
        found
    }

    /// The parameters of a macro, and whether the last one takes all that is left.
    fn parameters_of(&self, place: Place) -> Option<(usize, bool)> {
        let project = self.names.project();
        let declared = project.declared(place);
        if declared.kind != Kind::Macro || declared.is_from_build() {
            return None;
        }
        let bytes = self.names.bytes(c_linker::types::Spot::own(place.file))?;
        let rest = bytes.get(declared.word().end..)?;
        let inside = rest.strip_prefix(b"(")?;
        let end = inside.iter().position(|byte| *byte == b')')?;
        let inside = String::from_utf8_lossy(&inside[..end]).into_owned();
        if inside.contains('/') {
            return None;
        }
        let inside = inside.trim();
        let count = match inside {
            "" => 0,
            _ => inside.split(',').count(),
        };
        Some((count, inside.ends_with("...")))
    }

    /// `item a;`, when `item` is only the name of a structure.
    fn without_tag(&self) -> Vec<Diagnostic> {
        let project = self.names.project();
        let view = View::new(project, self.names.file);
        let mut found = Vec::new();
        for used in view.file().uses() {
            if used.kind != UseKind::Type || used.is_in_macro() || used.is_local() {
                continue;
            }
            let places = project.declared_as(used.name());
            let tag = |place: &Place| match project.declared(*place).kind {
                Kind::Struct => Some("struct"),
                Kind::Union => Some("union"),
                Kind::Enum => Some("enum"),
                _ => None,
            };
            let first = places.first().and_then(tag);
            let Some(word) = first.filter(|_| places.iter().all(|one| tag(one) == first)) else {
                continue;
            };
            let is_seen = places
                .iter()
                .any(|one| project.sees(self.names.file, one.file));
            let name = project.name(used.name());
            let place = used.word();
            let is_written = self.names.text.get(place.clone()) == Some(name.as_bytes());
            // `#ifdef DOXYGEN`: nobody compiles it.
            if !is_seen
                || *self.when(place.start) != Condition::Always
                || !is_written
                || self.names.is_type_of_system(name)
                || self.names.is_in_macro_call(place.start)
            {
                continue;
            }
            let message =
                format!("`{name}` is the name of a `{word}`: it needs `{word}` before it");
            let mut one = self.found(place.clone(), DiagnosticKind::UnknownName, message, None);
            one.fix = Some(Fix {
                title: format!("write `{word} {name}`"),
                edits: vec![(place.start..place.start, format!("{word} "))],
            });
            found.push(one);
        }
        found
    }
}

/// What is wrong in a number. `None` when nothing is.
fn wrong_number(text: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(text).replace('\'', "");
    let lower = text.to_ascii_lowercase();
    let what = |why: &str| Some(format!("`{text}` isn't a number: {why}"));
    let is_hex = lower.starts_with("0x");
    let is_binary = lower.starts_with("0b");
    let digits = |one: char| match (is_hex, is_binary) {
        (true, _) => one.is_ascii_hexdigit(),
        (_, true) => matches!(one, '0' | '1'),
        _ => one.is_ascii_digit(),
    };
    let body = if is_hex || is_binary {
        &lower[2..]
    } else {
        &lower[..]
    };
    let mut rest = body.trim_start_matches(digits);
    let has_digits = rest.len() < body.len() || rest.starts_with('.');
    if !has_digits {
        return if is_binary {
            None
        } else {
            what("its digits are missing")
        };
    }
    let mut is_float = false;
    if let Some(after) = rest.strip_prefix('.') {
        is_float = true;
        rest = after.trim_start_matches(digits);
        if rest.starts_with('.') {
            return what("it has two points");
        }
    }
    let power = if is_hex { 'p' } else { 'e' };
    if let Some(after) = rest.strip_prefix(power).filter(|_| !is_binary) {
        is_float = true;
        let after = after.strip_prefix(['+', '-']).unwrap_or(after);
        rest = after.trim_start_matches(|one: char| one.is_ascii_digit());
        if rest.len() == after.len() {
            return what("the digits of its power are missing");
        }
    }
    // `bne 1b`, in some assembly.
    if rest == "b" && !is_hex && !is_float {
        return None;
    }
    // The compilers have some of their own: `1.0q`, `2i`, `1ui64`, `1.0f16`.
    const ENDS: [&str; 22] = [
        "", "u", "l", "ul", "lu", "ll", "ull", "llu", "z", "uz", "zu", "f", "w", "q", "d", "df",
        "dd", "dl", "wb", "uwb", "wbu", "bf16",
    ];
    let end = rest.trim_end_matches(['i', 'j']);
    let is_sized = {
        let start = end.trim_end_matches(|one: char| one.is_ascii_digit());
        start.len() < end.len() && matches!(start, "i" | "ui" | "f")
            || matches!(end, "f32x" | "f64x" | "f128x")
    };
    if !ENDS.contains(&end) && !ENDS.contains(&rest) && !is_sized {
        return what(&format!("`{rest}` can't be at its end"));
    }
    let is_octal = !is_hex && !is_binary && !is_float && body.len() > 1 && body.starts_with('0');
    let is_bad = body[..body.len() - rest.len()].contains(['8', '9']);
    if is_octal && is_bad && !end.contains('f') {
        return what("after a first `0`, the digits go from 0 to 7");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::wrong_number;

    #[test]
    fn numbers() {
        for right in [
            "0",
            "12",
            "0x1fUL",
            "0b101",
            "0777",
            "1.5",
            "1.",
            ".5",
            "1e9",
            "1e-9",
            "0x1p3",
            "0x1.8p-3f",
            "08.5",
            "09e1",
            "1'000'000",
            "1ull",
            "1LLU",
            "2i",
            "1.0fi",
            "1.0q",
            "1ui64",
            "1.0f16",
            "0xEULL",
            "1uz",
            "0XFFu",
            "1.0DL",
        ] {
            assert_eq!(wrong_number(right.as_bytes()), None, "{right}");
        }
        for wrong in ["089", "0x", "0xZZ", "12abc", "1.2.3", "1e", "0b102", "1uu"] {
            assert!(wrong_number(wrong.as_bytes()).is_some(), "{wrong}");
        }
    }
}
