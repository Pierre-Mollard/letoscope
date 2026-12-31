//! Texts that depend on the configuration, such as the value of a variable.
//!
//! A text is a list of pieces, each with its condition: in one configuration, it is the pieces that
//! are there, one after the other. The spaces between the words stay out of the conditions, so a
//! list is still easy to cut into its words.
//!
//! In a piece, an unknown is only one character, from those that Unicode leaves to the programs. So
//! `lib$(NAME).a` is compared, cut and matched like any other word.

use std::collections::BTreeSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

use crate::conditions::{Conditions, Partial, PartialPart, Test, UnknownId, When};
use crate::hash::HashMap;

const FIRST_UNKNOWN: u32 = 0xF_0000;
const LAST_UNKNOWN: u32 = 0x10_FFFD;

/// With more different texts than this, a value is only an unknown.
const MAX_CHOICES: usize = 64;

/// The same for the words of a list that are not finished. There can be one for each architecture and each
/// processor: only one of them is there at a time, so they don't multiply.
const MAX_OPEN: usize = 512;

/// The character of an unknown. After the last one, they all share the same: they are then never
/// known, but nothing is wrong.
pub(crate) fn mark(unknown: UnknownId) -> char {
    let code = FIRST_UNKNOWN + unknown.0;
    // Two characters at the end of the first range are not allowed.
    let code = if code >= 0xF_FFFE { code + 2 } else { code };
    char::from_u32(code.min(LAST_UNKNOWN)).expect("inside the range")
}

/// An unknown in a text: its character, or its value when only one configuration is read.
pub(crate) fn text_of(conditions: &Conditions, unknown: UnknownId) -> String {
    let fixed = conditions.fixed(unknown);
    fixed.unwrap_or_else(|| mark(unknown).to_string())
}

/// The readable form of a text with unknowns.
pub(crate) fn partial(conditions: &Conditions, text: &str) -> Partial {
    let mut parts = Vec::new();
    let mut known = String::new();
    for letter in text.chars() {
        let Some(unknown) = unknown_of(letter) else {
            known.push(letter);
            continue;
        };
        if !known.is_empty() {
            parts.push(PartialPart::Known(std::mem::take(&mut known).into()));
        }
        parts.push(PartialPart::Unknown(conditions.get(unknown).clone()));
    }
    if !known.is_empty() {
        parts.push(PartialPart::Known(known.into()));
    }
    Partial(parts)
}

/// The unknown that a character is.
pub(crate) fn unknown_of(letter: char) -> Option<UnknownId> {
    let code = u32::from(letter);
    if code < FIRST_UNKNOWN {
        return None;
    }
    let code = if code > 0xF_FFFF { code - 2 } else { code };
    Some(UnknownId(code - FIRST_UNKNOWN))
}

pub(crate) fn has_unknown(text: &str) -> bool {
    // They are the only ones that UTF-8 writes with these first bytes.
    text.bytes().any(|byte| byte == 0xF3 || byte == 0xF4) && text.chars().any(is_unknown)
}

pub(crate) fn is_unknown(letter: char) -> bool {
    unknown_of(letter).is_some()
}

/// The unknown, when the text is nothing else.
pub(crate) fn only_unknown(text: &str) -> Option<UnknownId> {
    let mut letters = text.chars();
    let first = letters.next().and_then(unknown_of)?;
    letters.next().is_none().then_some(first)
}

/// A word of a list, or a whole text.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Word {
    pub when: When,
    pub text: Rc<str>,
}

impl Word {
    pub fn new(when: When, text: impl Into<Rc<str>>) -> Self {
        Self {
            when,
            text: text.into(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct Text {
    /// Without empty ones.
    pub pieces: Vec<Word>,
}

impl Text {
    pub fn literal(text: impl Into<Rc<str>>) -> Self {
        let mut found = Self::default();
        found.push(When::ALWAYS, text);
        found
    }

    pub fn push(&mut self, when: When, text: impl Into<Rc<str>>) {
        let text = text.into();
        if when != When::NEVER && !text.is_empty() {
            self.pieces.push(Word { when, text });
        }
    }

    pub fn unknown(conditions: &Conditions, unknown: UnknownId) -> Self {
        Self::literal(text_of(conditions, unknown))
    }

    pub fn append(&mut self, other: Self) {
        self.pieces.extend(other.pieces);
    }

    /// The same without the spaces around it, to put it beside another text. In one configuration, a
    /// list can have more of them than what Make gives.
    pub fn tight(self, conditions: &mut Conditions) -> Self {
        let is_end = |piece: Option<&Word>, at: fn(&str) -> Option<char>| {
            let letter = piece.and_then(|piece| at(&piece.text));
            letter.is_some_and(char::is_whitespace)
        };
        let has_space = is_end(self.pieces.first(), |text| text.chars().next())
            || is_end(self.pieces.last(), |text| text.chars().next_back())
            || self.pieces.len() > 1 && self.pieces.iter().any(|piece| is_space(&piece.text));
        if !has_space {
            return self;
        }
        // `$(space)` is only a space.
        let Some(words) = self.words(conditions).filter(|words| !words.is_empty()) else {
            return self;
        };
        let mut found = Self::default();
        let mut before = When::NEVER;
        for word in words {
            if conditions.and(before, word.when) != When::NEVER {
                found.push(When::ALWAYS, " ");
            }
            before = conditions.or(before, word.when);
            found.push(word.when, word.text);
        }
        found
    }

    /// A list, with a space after each word.
    pub fn list(words: impl IntoIterator<Item = Word>) -> Self {
        let mut found = Self::default();
        for word in words {
            found.push(word.when, word.text);
            found.push(When::ALWAYS, " ");
        }
        found
    }

    /// The text, when it is the same in all the configurations.
    pub fn always(&self) -> Option<Rc<str>> {
        if self.pieces.iter().any(|piece| piece.when != When::ALWAYS) {
            return None;
        }
        Some(match &self.pieces[..] {
            [] => "".into(),
            [piece] => piece.text.clone(),
            pieces => {
                let texts = pieces.iter().map(|piece| &*piece.text);
                texts.collect::<String>().into()
            }
        })
    }

    /// The same text, only when a condition is true.
    pub fn when(mut self, conditions: &mut Conditions, when: When) -> Self {
        if when != When::ALWAYS {
            for piece in &mut self.pieces {
                // A space can stay everywhere: it only separates words.
                if !is_space(&piece.text) {
                    piece.when = conditions.and(piece.when, when);
                }
            }
            self.pieces.retain(|piece| piece.when != When::NEVER);
        }
        self
    }

    /// When it contains something else than spaces.
    pub fn is_filled(&self, conditions: &mut Conditions) -> When {
        let mut filled = When::NEVER;
        for piece in &self.pieces {
            let inside = is_filled(conditions, &piece.text);
            let inside = conditions.and(inside, piece.when);
            filled = conditions.or(filled, inside);
        }
        filled
    }

    /// The words of a list, in order. A word can be made of several pieces: it is then given once
    /// for each different text. `None` when there are too many of them.
    pub fn words(&self, conditions: &mut Conditions) -> Option<Vec<Word>> {
        self.words_with(conditions, MAX_OPEN)
    }

    /// The same, with at most some different texts for the words that are not finished.
    pub fn words_with(&self, conditions: &mut Conditions, most: usize) -> Option<Vec<Word>> {
        let mut words = Vec::with_capacity(self.pieces.len() / 2 + 1);
        // The words that are not finished, for different configurations.
        let mut open: Vec<(When, Made)> = Vec::new();
        for piece in &self.pieces {
            let mut rest = &*piece.text;
            while !rest.is_empty() {
                let end = word_end(rest);
                let (part, after) = rest.split_at(end);
                if !part.is_empty() {
                    // The usual case: the whole word is there.
                    if open.is_empty() {
                        let is_whole = part.len() == piece.text.len();
                        let part = if is_whole {
                            piece.text.clone()
                        } else {
                            part.into()
                        };
                        if after.is_empty() {
                            open.push((piece.when, Made::One(part)));
                        } else {
                            words.push(Word::new(piece.when, part));
                        }
                    } else {
                        open = extended(conditions, open, piece.when, part);
                        if open.len() > most || conditions.is_line_too_long() {
                            return None;
                        }
                    }
                }
                rest = after.trim_start();
                if after.is_empty() || open.is_empty() {
                    continue;
                }
                if piece.when == When::ALWAYS {
                    let ended = open.drain(..);
                    words.extend(ended.map(|(when, text)| Word::new(when, text)));
                    continue;
                }
                let mut left = Vec::new();
                for (when, text) in open {
                    let ended = conditions.and(when, piece.when);
                    if ended != When::NEVER {
                        words.push(Word::new(ended, text.clone()));
                    }
                    let when = conditions.without(when, piece.when);
                    if when != When::NEVER {
                        left.push((when, text));
                    }
                }
                open = left;
            }
        }
        let open = open.into_iter();
        words.extend(open.map(|(when, text)| Word::new(when, text)));
        Some(words)
    }

    /// The different texts that it can be, with only one space between the words and none around.
    /// Their conditions cover all the configurations. `None` when there are too many of them.
    pub fn choices(&self, conditions: &mut Conditions) -> Option<Vec<Word>> {
        if let Some(text) = self.always() {
            let words: Vec<_> = text.split_whitespace().collect();
            return Some(vec![Word::new(When::ALWAYS, words.join(" "))]);
        }
        // Each text is a number: the one of the text without its last word, and this word. Two texts are then
        // compared without reading them.
        let mut texts: Vec<(usize, Rc<str>)> = vec![(0, "".into())];
        let mut numbers: HashMap<(usize, Rc<str>), usize> = HashMap::default();
        let mut open = vec![(When::ALWAYS, 0)];
        for word in self.words(conditions)? {
            let mut next: Vec<(When, usize)> = Vec::with_capacity(open.len() * 2);
            let mut add = |conditions: &mut Conditions, when, text| {
                if when == When::NEVER {
                    return;
                }
                match next.iter_mut().find(|(_, other)| *other == text) {
                    Some((known, _)) => *known = conditions.or(*known, when),
                    None => next.push((when, text)),
                }
            };
            for (when, text) in open {
                let with = conditions.and(when, word.when);
                let without = conditions.without(when, word.when);
                add(conditions, without, text);
                if with != When::NEVER {
                    let longer = (text, word.text.clone());
                    let number = *numbers.entry(longer).or_insert_with_key(|longer| {
                        texts.push(longer.clone());
                        texts.len() - 1
                    });
                    add(conditions, with, number);
                }
            }
            open = next;
            if open.len() > MAX_CHOICES {
                return None;
            }
        }
        let whole = |mut text: usize| {
            let mut words = Vec::new();
            while text != 0 {
                words.push(&*texts[text].1);
                text = texts[text].0;
            }
            words.reverse();
            words.join(" ")
        };
        let open = open.into_iter();
        Some(
            open.map(|(when, text)| Word::new(when, whole(text)))
                .collect(),
        )
    }

    /// The same with the spaces and the ends of lines as they are.
    pub fn exact_choices(&self, conditions: &mut Conditions) -> Option<Vec<Word>> {
        let mut open = vec![(When::ALWAYS, Made::Several(String::new()))];
        for piece in &self.pieces {
            open = extended(conditions, open, piece.when, &piece.text);
            if open.len() > MAX_CHOICES {
                return None;
            }
        }
        let open = open.into_iter();
        Some(open.map(|(when, text)| Word::new(when, text)).collect())
    }

    /// Joins the pieces between which `wanted` can be cut: `src/` in `$(D)/a.c`. When the conditions of these
    /// pieces are not the same, there is one text for each case.
    pub fn joined_for(&self, conditions: &mut Conditions, wanted: &str) -> Vec<Word> {
        let mut found: Vec<Word> = Vec::with_capacity(self.pieces.len());
        let mut open: Vec<Word> = Vec::new();
        let mut close = |conditions: &mut Conditions, open: &mut Vec<Word>| {
            let pieces = std::mem::take(open);
            let is_same = pieces.windows(2).all(|two| two[0].when == two[1].when);
            match &pieces[..] {
                [] | [_] => found.extend(pieces),
                [first, ..] if is_same => {
                    let texts = pieces.iter().map(|piece| &*piece.text);
                    let text: String = texts.collect();
                    found.push(Word::new(first.when, text));
                }
                _ => {
                    let text = Self { pieces };
                    match text.exact_choices(conditions) {
                        Some(choices) => {
                            let is_there =
                                |one: &Word| one.when != When::NEVER && !one.text.is_empty();
                            found.extend(choices.into_iter().filter(is_there));
                        }
                        None => found.extend(text.pieces),
                    }
                }
            }
        };
        // The starts of `wanted` that the open pieces can end with, by their length.
        let mut starts: BTreeSet<usize> = BTreeSet::new();
        for piece in &self.pieces {
            let ends = wanted.char_indices().map(|(at, _)| at).skip(1);
            let mut next: BTreeSet<usize> = ends
                .filter(|&at| piece.text.ends_with(&wanted[..at]))
                .collect();
            let mut is_cut = false;
            for &start in &starts {
                let rest = &wanted[start..];
                if piece.text.starts_with(rest) {
                    is_cut = true;
                } else if rest.starts_with(&*piece.text) {
                    is_cut = true;
                    next.insert(start + piece.text.len());
                }
            }
            // What is only there in some configurations can be skipped in the others.
            let is_always = piece.when == When::ALWAYS;
            if !is_cut && (starts.is_empty() || is_always) {
                close(conditions, &mut open);
                starts.clear();
            }
            if is_always {
                starts = next;
            } else {
                starts.append(&mut next);
            }
            open.push(piece.clone());
        }
        close(conditions, &mut open);
        found
    }

    /// Cuts the lines of a Makefile where the rest doesn't depend on what comes before. Six optional blocks
    /// are then read one by one, and not as 64 different texts.
    pub fn blocks(&self) -> Vec<Self> {
        const INSIDE: [&str; 8] = [
            "ifeq", "ifneq", "ifdef", "ifndef", "else", "endif", "define", "endef",
        ];
        let first_words = |text: &str| {
            let mut words = text
                .lines()
                .filter_map(|line| line.split_whitespace().next());
            words.any(|word| INSIDE.contains(&word))
        };
        if self.pieces.iter().any(|piece| first_words(&piece.text)) {
            return vec![self.clone()];
        }
        let mut found: Vec<Self> = Vec::new();
        let mut open = Self::default();
        for piece in &self.pieces {
            if open.pieces.is_empty() && piece.text.chars().all(|one| one == ' ') {
                continue;
            }
            // A command belongs to the rule before.
            if open.pieces.is_empty()
                && piece.text.starts_with('\t')
                && let Some(last) = found.pop()
            {
                open = last;
            }
            open.pieces.push(piece.clone());
            let is_line = piece.text.ends_with('\n') && !piece.text.ends_with("\\\n");
            let is_whole = piece.when == When::ALWAYS
                || open.pieces.iter().all(|other| other.when == piece.when);
            if is_line && is_whole {
                found.push(std::mem::take(&mut open));
            }
        }
        if !open.pieces.is_empty() {
            found.push(open);
        }
        found
    }

    /// To show it, or to give a name to what it makes.
    pub fn describe(&self, conditions: &Conditions) -> String {
        let mut shown = String::new();
        for piece in &self.pieces {
            shown += &describe(conditions, &piece.text);
        }
        let words: Vec<_> = shown.split_whitespace().collect();
        words.join(" ")
    }
}

fn is_space(text: &str) -> bool {
    text.chars().all(char::is_whitespace)
}

/// Where the first space is, or the end.
fn word_end(text: &str) -> usize {
    let is_end = |byte: u8| !byte.is_ascii() || matches!(byte, b' ' | b'\t'..=b'\r');
    match text.bytes().position(is_end) {
        // There are also spaces that are not in ASCII.
        Some(at) if !text.as_bytes()[at].is_ascii() => {
            let end = text[at..].find(char::is_whitespace);
            end.map_or(text.len(), |end| at + end)
        }
        end => end.unwrap_or(text.len()),
    }
}

/// A text that is being made. Most of them have only one piece, which is not copied.
#[derive(Clone)]
enum Made {
    One(Rc<str>),
    Several(String),
}

impl Made {
    fn with(self, part: &str) -> Self {
        Self::Several(match self {
            Self::One(first) => {
                let mut text = String::with_capacity(first.len() + part.len());
                text.push_str(&first);
                text.push_str(part);
                text
            }
            Self::Several(text) => text + part,
        })
    }
}

impl From<Made> for Rc<str> {
    fn from(made: Made) -> Self {
        match made {
            Made::One(text) => text,
            Made::Several(text) => text.into(),
        }
    }
}

/// Adds a text at the end of those of the configurations where it is there.
fn extended(
    conditions: &mut Conditions,
    mut open: Vec<(When, Made)>,
    when: When,
    part: &str,
) -> Vec<(When, Made)> {
    // The usual case: all of them are for the same configurations.
    if let [(known, _)] = open[..]
        && known == when
    {
        let one = open.pop();
        open.extend(one.map(|(when, text)| (when, text.with(part))));
        return open;
    }
    let mut extended = Vec::with_capacity(open.len() + 1);
    let mut left = when;
    for (known, text) in open {
        let with = conditions.and(known, when);
        let without = conditions.without(known, when);
        left = conditions.without(left, known);
        if without != When::NEVER {
            extended.push((without, text.clone()));
        }
        if with != When::NEVER {
            extended.push((with, text.with(part)));
        }
    }
    if left != When::NEVER {
        extended.push((left, Made::One(part.into())));
    }
    extended
}

/// When a text contains something else than spaces.
pub(crate) fn is_filled(conditions: &mut Conditions, text: &str) -> When {
    let mut filled = When::NEVER;
    for letter in text.chars() {
        match unknown_of(letter) {
            Some(unknown) => {
                let empty = conditions.is_empty(unknown);
                let given = conditions.not(empty);
                filled = conditions.or(filled, given);
            }
            None if letter.is_whitespace() => {}
            None => return When::ALWAYS,
        }
    }
    filled
}

/// When two texts are the same.
pub(crate) fn are_same(conditions: &mut Conditions, one: &str, other: &str) -> When {
    if one == other {
        return When::ALWAYS;
    }
    match (has_unknown(one), has_unknown(other)) {
        (false, false) => When::NEVER,
        (true, false) => is(conditions, one, other),
        (false, true) => is(conditions, other, one),
        (true, true) if !can_be_same(one, other) => When::NEVER,
        (true, true) => {
            let one = partial(conditions, one);
            let other = partial(conditions, other);
            // The same test, whichever comes first.
            let (one, other) = if one <= other {
                (one, other)
            } else {
                (other, one)
            };
            conditions.test(Test::Same(one, other))
        }
    }
}

/// Whether what is known at both ends of two texts can be the same: never for `a$(A).o` and `b$(B).o`.
pub(crate) fn can_be_same(one: &str, other: &str) -> bool {
    let start = |text: &str| text.find(is_unknown).unwrap_or(text.len());
    let end = |text: &str| {
        let last = text.char_indices().rfind(|(_, letter)| is_unknown(*letter));
        last.map_or(0, |(at, letter)| at + letter.len_utf8())
    };
    let starts = (&one[..start(one)], &other[..start(other)]);
    let ends = (&one[end(one)..], &other[end(other)..]);
    (starts.0.starts_with(starts.1) || starts.1.starts_with(starts.0))
        && (ends.0.ends_with(ends.1) || ends.1.ends_with(ends.0))
}

/// When a text with an unknown is the same as one without any.
fn is(conditions: &mut Conditions, unknown: &str, known: &str) -> When {
    if known.is_empty() {
        let filled = is_filled(conditions, unknown);
        return conditions.not(filled);
    }
    let first = unknown.find(is_unknown).expect("it has an unknown");
    let last = unknown.rfind(is_unknown).expect("it has an unknown");
    let letter = unknown[last..].chars().next().expect("it has an unknown");
    let (before, after) = (&unknown[..first], &unknown[last + letter.len_utf8()..]);
    let inside = known.strip_prefix(before);
    let Some(inside) = inside.and_then(|rest| rest.strip_suffix(after)) else {
        return When::NEVER;
    };
    match unknown_of(letter) {
        Some(id) if first == last => conditions.is(id, inside),
        _ => {
            let one = partial(conditions, unknown);
            let other = partial(conditions, known);
            conditions.test(Test::Same(one, other))
        }
    }
}

/// A text with the names of its unknowns: `lib$(NAME).a`.
///
/// The name of an unknown can have others, always older than it: `$(patsubst %.h,%.o,$(NAME)/a.h)`. When each one has the one before
/// it twice, as with a list of `CFLAGS := $(CFLAGS) $(call cc-option,-Wall)`, the whole text doubles each time: only its start is
/// then written, with a number that is the one of the whole.
pub(crate) fn describe(conditions: &Conditions, text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    write_names(conditions, text, &mut shown);
    if shown.len() <= MOST_WRITTEN {
        return shown;
    }
    let mut end = START_OF_LONG;
    while !shown.is_char_boundary(end) {
        end -= 1;
    }
    let number = number_of(conditions, text, &mut HashMap::default());
    format!("{}... #{number:016x}", &shown[..end])
}

/// Beyond this, in bytes, a text is only written by its start.
const MOST_WRITTEN: usize = 8000;
const START_OF_LONG: usize = 200;

/// Stops once it is too long.
fn write_names(conditions: &Conditions, text: &str, shown: &mut String) {
    if !has_unknown(text) {
        return *shown += text;
    }
    for letter in text.chars() {
        match unknown_of(letter) {
            Some(unknown) => write_names(conditions, &conditions.get(unknown).to_string(), shown),
            None => shown.push(letter),
        }
        if shown.len() > MOST_WRITTEN {
            return;
        }
    }
}

/// The same number for the same text, without writing it. Each unknown is only read once.
fn number_of(conditions: &Conditions, text: &str, known: &mut HashMap<UnknownId, u64>) -> u64 {
    let mut number = DefaultHasher::new();
    for letter in text.chars() {
        let Some(unknown) = unknown_of(letter) else {
            letter.hash(&mut number);
            continue;
        };
        let inside = match known.get(&unknown) {
            Some(&inside) => inside,
            None => {
                let name = conditions.get(unknown).to_string();
                let inside = number_of(conditions, &name, known);
                known.insert(unknown, inside);
                inside
            }
        };
        inside.hash(&mut number);
    }
    number.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conditions::Unknown;

    fn show(conditions: &Conditions, words: Option<Vec<Word>>) -> Vec<String> {
        let words = words.expect("not too many").into_iter();
        let show = |word: Word| {
            let text = describe(conditions, &word.text);
            match word.when {
                When::ALWAYS => text,
                when => format!("{text} when {}", conditions.describe(when)),
            }
        };
        words.map(show).collect()
    }

    #[test]
    fn words_with_conditions() {
        let mut all = Conditions::new(None);
        let a = all.unknown(Unknown::Option("A".into()));
        let yes = all.is(a, "yes");
        let no = all.not(yes);
        let mut text = Text::literal("a.o lib");
        text.push(yes, "x");
        text.push(no, "y z");
        text.push(When::ALWAYS, ".o  ");
        text.push(yes, "last");
        let words = text.words(&mut all);
        let expected = [
            "a.o",
            "liby when A != yes",
            "libx.o when A = yes",
            "z.o when A != yes",
            "last when A = yes",
        ];
        let mut found = show(&all, words);
        found.sort();
        let mut expected: Vec<_> = expected.map(str::to_owned).into();
        expected.sort();
        assert_eq!(found, expected);
        let choices = text.choices(&mut all);
        let mut found = show(&all, choices);
        found.sort();
        let expected = ["a.o libx.o last when A = yes", "a.o liby z.o when A != yes"];
        assert_eq!(found, expected);
    }

    #[test]
    fn unknown_words() {
        let mut all = Conditions::new(None);
        let a = all.unknown(Unknown::Option("A".into()));
        let text = format!("lib{}.a", mark(a));
        assert!(has_unknown(&text) && !has_unknown("libé.a"));
        assert_eq!(describe(&all, &text), "lib$(A).a");
        let same = are_same(&mut all, &text, "libz.a");
        assert_eq!(all.describe(same).to_string(), "A = z");
        assert_eq!(are_same(&mut all, &text, "libz.so"), When::NEVER);
        let empty = are_same(&mut all, "", &mark(a).to_string());
        assert_eq!(all.describe(empty).to_string(), "A is empty");
        for id in [0, 65533, 65534, 65535, 100_000] {
            assert_eq!(unknown_of(mark(UnknownId(id))), Some(UnknownId(id)));
        }
    }
}
