//! The texts of CMake, for all the configurations.
//!
//! A list of CMake is a text with a `;` between its values. Here, this `;` is a space, so that the lists are
//! cut like those of Make. The other spaces are hidden behind characters that no program writes.

use std::rc::Rc;

use crate::conditions::{Conditions, When};
use crate::text::{Text, Word, describe};

const HIDDEN: [(char, char); 4] = [
    (' ', '\u{E001}'),
    ('\t', '\u{E002}'),
    ('\n', '\u{E003}'),
    // `\;`
    (';', '\u{E004}'),
];

/// A `;` that doesn't cut a list.
pub(super) const SEMICOLON: char = HIDDEN[3].1;

/// A text as it is written in a file.
pub(super) fn hidden(text: &str) -> String {
    let letters = text.chars().filter(|one| *one != '\r');
    let letters = letters.map(|one| match one {
        ';' => ' ',
        _ => hidden_letter(one),
    });
    letters.collect()
}

pub(super) fn hidden_letter(letter: char) -> char {
    let known = HIDDEN[..3].iter().find(|(shown, _)| *shown == letter);
    known.map_or(letter, |(_, hidden)| *hidden)
}

/// The text that a program receives. The values of a list have a `;` between them.
pub(super) fn plain(text: &str) -> String {
    let letters = text.chars().map(|one| match one {
        ' ' => ';',
        _ => {
            let known = HIDDEN.iter().find(|(_, hidden)| *hidden == one);
            known.map_or(one, |(shown, _)| *shown)
        }
    });
    letters.collect()
}

/// To show it: with the names of what is not known.
pub(super) fn shown(conditions: &Conditions, text: &str) -> String {
    describe(conditions, &plain(text))
}

/// One argument of a command: a value of a list, or a whole text between quotes.
#[derive(Clone, Debug)]
pub(super) struct Item {
    pub when: When,
    pub value: Text,
    /// It is one of several values, never two of them: `${KIND}`, which is `STATIC` or `SHARED`.
    pub is_choice: bool,
}

impl Item {
    pub fn new(when: When, value: Text) -> Self {
        Self {
            when,
            value,
            is_choice: false,
        }
    }

    pub fn word(word: Word) -> Self {
        Self::new(word.when, Text::literal(word.text))
    }

    /// Its text, when it is the same in all the configurations where it is there.
    pub fn always(&self) -> Option<Rc<str>> {
        self.value.always()
    }

    /// Whether it is this word.
    pub fn is(&self, word: &str) -> bool {
        self.always().is_some_and(|text| *text == *word)
    }
}

/// The items as a list.
pub(super) fn list(conditions: &mut Conditions, items: &[Item]) -> Text {
    let mut found = Text::default();
    for (at, item) in items.iter().enumerate() {
        if at > 0 {
            found.push(When::ALWAYS, " ");
        }
        found.append(item.value.clone().when(conditions, item.when));
    }
    found
}

/// A value that is replaced in some configurations. What both have is only there once: with
/// `set(FLAGS "${FLAGS} -g")` in some `if`, the value would be twice as long after each one.
pub(super) fn replaced(conditions: &mut Conditions, known: Text, new: Text, now: When) -> Text {
    /// How far a piece can be from the same one.
    const FAR: usize = 200;
    if now == When::ALWAYS || known.pieces.is_empty() {
        return new.when(conditions, now);
    }
    let not_now = conditions.not(now);
    let mut found = Text::default();
    let mut left = &new.pieces[..];
    // Whether each one is in the middle of a word: a space of the other one must not cut it.
    let (mut is_known_open, mut is_new_open) = (false, false);
    for piece in known.pieces {
        // A space is everywhere: it says nothing.
        let is_separator = &*piece.text == " ";
        let far = if is_separator { 1 } else { FAR };
        // Its condition can be written in another way: only what it says in these configurations counts.
        let here = conditions.and(piece.when, now);
        let mut is_same = |other: &Word| {
            other.text == piece.text
                && (other.when == piece.when || conditions.and(other.when, now) == here)
        };
        let same = left.iter().take(far).position(&mut is_same);
        match same {
            Some(at) => {
                for new in &left[..at] {
                    push_when(conditions, &mut found, new, now, is_known_open);
                }
                left = &left[at + 1..];
                is_new_open = !is_separator;
                found.pieces.push(piece);
            }
            None => push_when(conditions, &mut found, &piece, not_now, is_new_open),
        }
        is_known_open = !is_separator;
    }
    for new in left {
        push_when(conditions, &mut found, new, now, is_known_open);
    }
    found
}

/// `is_open` is for the other value.
fn push_when(
    conditions: &mut Conditions,
    text: &mut Text,
    piece: &Word,
    when: When,
    is_open: bool,
) {
    let when = match &*piece.text {
        // It only separates the values.
        " " if !is_open => piece.when,
        _ => conditions.and(piece.when, when),
    };
    text.push(when, piece.text.clone());
}

/// What `if` thinks of a text that is not the name of a variable. `None` when it can be one.
pub(super) fn constant(text: &str) -> Option<bool> {
    let upper = text.to_ascii_uppercase();
    match &*upper {
        "1" | "ON" | "YES" | "TRUE" | "Y" => Some(true),
        "0" | "OFF" | "NO" | "FALSE" | "N" | "IGNORE" | "NOTFOUND" | "" => Some(false),
        _ if upper.ends_with("-NOTFOUND") => Some(false),
        _ => {
            let number = text.parse::<f64>().ok();
            // `inf` and `nan` are names.
            let is_number =
                text.starts_with(|one: char| one.is_ascii_digit() || "+-.".contains(one));
            number.filter(|_| is_number).map(|number| number != 0.0)
        }
    }
}

/// `1.2.10` and `1.2.9`: compared number by number.
pub(super) fn compare_versions(one: &str, other: &str) -> std::cmp::Ordering {
    let numbers = |text: &str| -> Vec<u64> {
        let end = text.find(|one: char| !one.is_ascii_digit() && one != '.');
        let parts = text[..end.unwrap_or(text.len())].split('.');
        parts.map(|part| part.parse().unwrap_or(0)).collect()
    };
    let (mut one, mut other) = (numbers(one), numbers(other));
    let length = one.len().max(other.len());
    one.resize(length, 0);
    other.resize(length, 0);
    one.cmp(&other)
}
