//! Cuts the lines of a recipe into commands, as the shell does. Nothing is run.
//!
//! A line depends on the configuration, as everything else: `$(QUIET)cc -c a.c` can be one command or
//! two. So what is between quotes is first hidden, then the line is cut like any list.

use std::rc::Rc;

use crate::conditions::{Conditions, When};
use crate::text::{Text, Word};

/// A command, with the condition of each of its words.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Command {
    pub when: When,
    pub words: Vec<Word>,
    /// How many `(` are open around it.
    pub depth: usize,
}

/// The commands of a recipe.
#[derive(Debug, Default)]
pub(crate) struct Commands {
    pub list: Vec<Command>,
    /// The texts between quotes that depend on the configuration, such as `"$(CFLAGS)"`. In the words,
    /// each one is only a character.
    quoted: Vec<Text>,
}

impl Commands {
    /// The text of a word, or of a part of it.
    pub fn text(&self, word: &str) -> Text {
        let mut found = Text::default();
        let mut known = String::new();
        for letter in word.chars() {
            let number = u32::from(letter).wrapping_sub(FIRST_QUOTED) as usize;
            match self.quoted.get(number) {
                Some(text) => {
                    found.push(When::ALWAYS, std::mem::take(&mut known));
                    found.append(text.clone());
                }
                None => known.push(letter),
            }
        }
        found.push(When::ALWAYS, known);
        found
    }

    /// The different texts of a word. `None` when there are too many of them.
    pub fn choices(&self, conditions: &mut Conditions, word: &Word) -> Option<Vec<Word>> {
        if !has_quoted(&word.text) {
            return Some(vec![word.clone()]);
        }
        let text = self.text(&word.text).when(conditions, word.when);
        let mut choices = text.exact_choices(conditions)?;
        for choice in &mut choices {
            choice.when = conditions.and(choice.when, word.when);
        }
        choices.retain(|choice| choice.when != When::NEVER);
        Some(choices)
    }
}

/// Whether a word has a text between quotes that depends on the configuration.
pub(crate) fn has_quoted(word: &str) -> bool {
    let is_quoted = |letter: char| (FIRST_QUOTED..LAST_QUOTED).contains(&u32::from(letter));
    !word.is_ascii() && word.contains(is_quoted)
}

// Characters that no program writes, for what the shell sees in the line.
const EMPTY: char = '\u{E000}';
const SPACE: char = '\u{E001}';
const TAB: char = '\u{E002}';
const LINE: char = '\u{E003}';
const END: char = '\u{E010}';
const OPEN: char = '\u{E011}';
const CLOSE: char = '\u{E012}';
const REDIRECT: char = '\u{E013}';
const FIRST_QUOTED: u32 = 0xE100;
const LAST_QUOTED: u32 = 0xF8FF;

/// The commands of a line. `None` when it depends on too many things.
pub(crate) fn commands(conditions: &mut Conditions, line: &Text) -> Option<Commands> {
    let mut hidden = Text::default();
    let mut lexer = Lexer::default();
    for (at, piece) in line.pieces.iter().enumerate() {
        let is_last = at + 1 == line.pieces.len();
        hidden.push(piece.when, lexer.hide(piece, is_last));
    }
    hidden.push(When::ALWAYS, format!(" {END} "));
    let mut found = Vec::new();
    // The commands that are not finished, for different configurations.
    let mut open = vec![Command {
        when: When::ALWAYS,
        words: Vec::new(),
        depth: 0,
    }];
    for word in hidden.words(conditions)? {
        if conditions.is_line_too_long() {
            return None;
        }
        let mut letters = word.text.chars();
        let first = letters.next().unwrap_or_default();
        let is_end = matches!(first, END | OPEN | CLOSE) && letters.next().is_none();
        if !is_end {
            for command in &mut open {
                if !conditions.are_never_both(command.when, word.when) {
                    command.words.push(word.clone());
                }
            }
            continue;
        }
        let mut next = Vec::with_capacity(open.len() + 1);
        let mut started = When::NEVER;
        let mut depth = 0;
        for mut command in open {
            let with = conditions.and(command.when, word.when);
            if with == When::NEVER {
                next.push(command);
                continue;
            }
            let without = conditions.without(command.when, word.when);
            started = conditions.or(started, with);
            depth = match first {
                OPEN => command.depth + 1,
                CLOSE => command.depth.saturating_sub(1),
                _ => command.depth,
            };
            if !command.words.is_empty() {
                found.push(shown(conditions, &command, with));
            }
            if without != When::NEVER {
                command.when = without;
                next.push(command);
            }
        }
        if started != When::NEVER {
            next.push(Command {
                when: started,
                words: Vec::new(),
                depth,
            });
        }
        open = next;
    }
    Some(Commands {
        list: found,
        quoted: lexer.quoted,
    })
}

/// The words of a command as the program receives them, without the files of `> file`.
fn shown(conditions: &mut Conditions, command: &Command, when: When) -> Command {
    let mut words: Vec<Word> = Vec::with_capacity(command.words.len());
    let mut is_file = false;
    for word in &command.words {
        // What is always true for this command says nothing.
        let there = conditions.inside(word.when, when);
        if there == When::NEVER {
            continue;
        }
        if word.text.starts_with(REDIRECT) {
            is_file = true;
            continue;
        }
        if std::mem::take(&mut is_file) {
            continue;
        }
        let mut text = match word.text.is_ascii() {
            true => word.text.clone(),
            false => plain(&word.text).into(),
        };
        // `@cc`, `-rm`: how Make runs the line.
        if words.is_empty() {
            if text.starts_with(['@', '-', '+']) {
                text = text.trim_start_matches(['@', '-', '+']).into();
            }
            if text.is_empty() {
                continue;
            }
        }
        words.push(Word::new(there, text));
    }
    Command {
        when,
        words,
        depth: command.depth,
    }
}

/// Where the reading of a line is. A condition usually contains whole words and closes its quotes, so
/// this is the same for all the configurations.
#[derive(Default)]
struct Lexer {
    quote: Option<char>,
    /// The brackets that are open in `$(command)`.
    depth: usize,
    /// In `# comment`.
    is_comment: bool,
    /// The text between quotes that started in another piece.
    open: Option<Text>,
    quoted: Vec<Text>,
}

impl Lexer {
    /// Hides what is between quotes, and marks the end of each command.
    fn hide(&mut self, piece: &Word, is_last: bool) -> Rc<str> {
        let is_special = |byte| {
            matches!(
                byte,
                b'\''
                    | b'"'
                    | b'`'
                    | b'\\'
                    | b'$'
                    | b'#'
                    | b';'
                    | b'\n'
                    | b'|'
                    | b'&'
                    | b'('
                    | b')'
                    | b'<'
                    | b'>'
            )
        };
        let is_inside = self.quote.is_some() || self.depth > 0 || self.is_comment;
        if !is_inside && !piece.text.bytes().any(is_special) {
            return piece.text.clone();
        }
        self.hide_special(piece, is_last).into()
    }

    fn hide_special(&mut self, piece: &Word, is_last: bool) -> String {
        let mut found = String::with_capacity(piece.text.len() + 8);
        // Where the text between quotes starts, in what is found.
        let mut start = 0;
        let mut letters = piece.text.chars().peekable();
        while let Some(one) = letters.next() {
            if self.is_comment {
                if one == '\n' {
                    self.is_comment = false;
                    found.extend([' ', END, ' ']);
                }
                continue;
            }
            if self.depth > 0 {
                match one {
                    '(' => self.depth += 1,
                    ')' => self.depth -= 1,
                    _ => {}
                }
                found.push(hidden(one));
                continue;
            }
            match (self.quote, one) {
                (None, '\'' | '"' | '`') => {
                    self.quote = Some(one);
                    found.push(EMPTY);
                    start = found.len();
                }
                (Some(quote), _) if one == quote => {
                    self.quote = None;
                    if let Some(mut text) = self.open.take() {
                        text.push(piece.when, plain(&found[start..]));
                        found.truncate(start);
                        self.quoted.push(text);
                    }
                }
                (Some('\''), _) => found.push(hidden(one)),
                (_, '\\') => match letters.next() {
                    // The line continues.
                    Some('\n') => {
                        if self.quote.is_none() {
                            found.push(' ');
                        }
                    }
                    Some(next) => {
                        if self.quote.is_some() && !matches!(next, '"' | '\\' | '$' | '`') {
                            found.push('\\');
                        }
                        found.push(hidden(next));
                    }
                    None => found.push('\\'),
                },
                (_, '$') if letters.peek() == Some(&'(') => {
                    letters.next();
                    self.depth = 1;
                    found += "$(";
                }
                (Some(_), _) => found.push(hidden(one)),
                (None, '#') if found.ends_with(' ') || found.is_empty() => self.is_comment = true,
                (None, ';' | '\n' | '|' | '&') => found.extend([' ', END, ' ']),
                (None, '(') => found.extend([' ', OPEN, ' ']),
                (None, ')') => found.extend([' ', CLOSE, ' ']),
                (None, '<' | '>') => {
                    // `2>&1`
                    let word = found.rfind(char::is_whitespace).map_or(0, |at| at + 1);
                    if found[word..].bytes().all(|byte| byte.is_ascii_digit()) {
                        found.truncate(word);
                    }
                    let mut has_file = true;
                    while let Some(next) = letters.next_if(|one| matches!(one, '<' | '>' | '&')) {
                        has_file = next != '&';
                    }
                    if has_file {
                        found.extend([' ', REDIRECT, ' ']);
                    } else {
                        while letters
                            .next_if(|one| one.is_ascii_digit() || *one == '-')
                            .is_some()
                        {}
                        found.push(' ');
                    }
                }
                (None, _) => found.push(one),
            }
        }
        // The quotes are closed in another piece.
        if self.quote.is_some() && !is_last {
            let number = FIRST_QUOTED + self.quoted.len() as u32;
            if self.open.is_none()
                && number < LAST_QUOTED
                && let Some(letter) = char::from_u32(number)
            {
                let mut text = Text::default();
                text.push(piece.when, plain(&found[start..]));
                self.open = Some(text);
                found.truncate(start);
                found.push(letter);
            } else if let Some(text) = &mut self.open {
                text.push(piece.when, plain(&found[start..]));
                found.truncate(start);
            }
        }
        found
    }
}

/// A text without the characters that hide something.
fn plain(text: &str) -> String {
    let letters = text.chars().filter(|one| *one != EMPTY);
    let letters = letters.map(|one| match one {
        SPACE => ' ',
        TAB => '\t',
        LINE => '\n',
        _ => one,
    });
    letters.collect()
}

fn hidden(one: char) -> char {
    match one {
        ' ' => SPACE,
        '\t' => TAB,
        '\n' => LINE,
        _ => one,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conditions::Unknown;

    fn show(conditions: &mut Conditions, line: &Text) -> Vec<String> {
        let commands = commands(conditions, line).unwrap().list.into_iter();
        let show = |command: Command| {
            let words = command.words.iter().map(|word| match word.when {
                When::ALWAYS => format!("[{}]", word.text),
                when => format!("[{} when {}]", word.text, conditions.describe(when)),
            });
            let words = words.collect::<Vec<_>>().concat();
            match command.when {
                When::ALWAYS => words,
                when => format!("{words} when {}", conditions.describe(when)),
            }
        };
        commands.map(show).collect()
    }

    #[test]
    fn simple_commands() {
        let line =
            "@-cd 'my dir' && cc -DA=\"b c\" -DB='' -DC=\\\"x\\\" a.c 2>&1 >out; x=$(ls; ls) # no";
        let found = show(&mut Conditions::new(None), &Text::literal(line));
        let expected = [
            "[cd][my dir]",
            "[cc][-DA=b c][-DB=][-DC=\"x\"][a.c]",
            "[x=$(ls; ls)]",
        ];
        assert_eq!(found, expected);
        let line = "for a in b c; do \\\n  (make -C $a) || exit 1; \\\ndone\ncc a.c";
        let found = show(&mut Conditions::new(None), &Text::literal(line));
        let expected = [
            "[for][a][in][b][c]",
            "[do]",
            "[make][-C][$a]",
            "[exit][1]",
            "[done]",
            "[cc][a.c]",
        ];
        assert_eq!(found, expected);
    }

    #[test]
    fn quotes_around_something_that_changes() {
        let mut all = Conditions::new(None);
        let debug = all.unknown(Unknown::Option("DEBUG".into()));
        let debug = all.is_set(debug);
        let mut line = Text::literal("make A=\"-w ");
        line.push(debug, "-g -DX='a b'");
        line.push(When::ALWAYS, " -c\" 'b c'");
        let found = commands(&mut all, &line).unwrap();
        let words = &found.list[0].words;
        assert_eq!(words.len(), 3);
        assert_eq!(&*words[2].text, "b c");
        let value = found.text(words[1].text.strip_prefix("A=").unwrap());
        assert_eq!(value.pieces.len(), 3);
        assert_eq!(
            (value.pieces[1].when, &*value.pieces[1].text),
            (debug, "-g -DX='a b'")
        );
        assert!(has_quoted(&words[1].text) && !has_quoted(&words[2].text));
        let choices = found.choices(&mut all, &words[1]).unwrap();
        let mut choices: Vec<_> = choices.iter().map(|word| &*word.text).collect();
        choices.sort();
        assert_eq!(choices, ["A=-w  -c", "A=-w -g -DX='a b' -c"]);
    }

    #[test]
    fn a_command_that_is_not_always_there() {
        let mut all = Conditions::new(None);
        let quiet = all.unknown(Unknown::Option("V".into()));
        let quiet = all.is_empty(quiet);
        let mut line = Text::default();
        line.push(quiet, "@echo CC;");
        line.push(When::ALWAYS, "cc ");
        line.push(quiet, "-w");
        line.push(When::ALWAYS, " -c a.c");
        let mut found = show(&mut all, &line);
        found.sort();
        let expected = [
            "[cc][-c][a.c] when V is not empty",
            "[cc][-w][-c][a.c] when V is empty",
            "[echo][CC] when V is empty",
        ];
        assert_eq!(found, expected);
    }
}
