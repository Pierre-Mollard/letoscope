//! Cuts a CMake file into its commands. Nothing is replaced here.

use std::rc::Rc;

/// `set(NAME a b)`
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Command {
    /// In lower case: CMake makes no difference.
    pub name: Rc<str>,
    pub arguments: Vec<Argument>,
    /// Starts at 1.
    pub line: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Argument {
    pub kind: Kind,
    /// Without the quotes. The variables and the `\` are still there.
    pub text: Rc<str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// `a.c` or `${FILES}`: a list gives several arguments.
    Bare,
    /// `"a b"`: always one argument.
    Quoted,
    /// `[=[a]=]`: nothing is replaced.
    Bracket,
    /// `(` and `)` inside the arguments, for `if`.
    Open,
    Close,
}

impl Argument {
    /// Whether it is this word, without quotes.
    pub fn is(&self, word: &str) -> bool {
        self.kind == Kind::Bare && *self.text == *word
    }
}

struct Reader<'t> {
    text: &'t str,
    at: usize,
    line: usize,
}

/// The commands of a file, and the lines that are not understood.
pub(super) fn commands(text: &str) -> (Vec<Command>, Vec<usize>) {
    let mut reader = Reader {
        text,
        at: 0,
        line: 1,
    };
    let (mut found, mut lost) = (Vec::new(), Vec::new());
    loop {
        reader.space();
        if reader.at >= text.len() {
            return (found, lost);
        }
        let line = reader.line;
        match reader.command() {
            Some(command) => found.push(command),
            None => {
                lost.push(line);
                let rest = &text[reader.at..];
                reader.skip(rest.find('\n').map_or(rest.len(), |end| end + 1));
            }
        }
    }
}

impl<'t> Reader<'t> {
    fn rest(&self) -> &'t str {
        &self.text[self.at..]
    }

    fn skip(&mut self, length: usize) -> &'t str {
        let skipped = &self.rest()[..length];
        self.line += skipped.matches('\n').count();
        self.at += length;
        skipped
    }

    /// Skips the spaces and the comments.
    fn space(&mut self) {
        loop {
            let rest = self.rest();
            let spaces = rest.len() - rest.trim_start().len();
            self.skip(spaces);
            let Some(comment) = self.rest().strip_prefix('#') else {
                if spaces == 0 {
                    return;
                }
                continue;
            };
            if let Some((_, length)) = bracket(comment) {
                self.skip(1 + length);
            } else {
                self.skip(self.rest().find('\n').unwrap_or(self.rest().len()));
            }
        }
    }

    fn command(&mut self) -> Option<Command> {
        let line = self.line;
        let is_part = |one: char| one.is_ascii_alphanumeric() || one == '_';
        let rest = self.rest();
        let end = rest.find(|one| !is_part(one)).unwrap_or(rest.len());
        let after = rest[end..].trim_start_matches([' ', '\t']);
        if end == 0 || !after.starts_with('(') {
            return None;
        }
        let name = rest[..end].to_ascii_lowercase();
        self.skip(rest.len() - after.len() + 1);
        let mut arguments = Vec::new();
        let mut depth = 0;
        loop {
            self.space();
            let rest = self.rest();
            let kind = match rest.chars().next()? {
                ')' if depth == 0 => {
                    self.skip(1);
                    let name = name.into();
                    return Some(Command {
                        name,
                        arguments,
                        line,
                    });
                }
                '(' => {
                    depth += 1;
                    Kind::Open
                }
                ')' => {
                    depth -= 1;
                    Kind::Close
                }
                _ => {
                    arguments.push(self.argument()?);
                    continue;
                }
            };
            let text = self.skip(1).into();
            arguments.push(Argument { kind, text });
        }
    }

    fn argument(&mut self) -> Option<Argument> {
        let rest = self.rest();
        if let Some((inside, length)) = bracket(rest) {
            self.skip(length);
            return Some(Argument {
                kind: Kind::Bracket,
                text: inside.into(),
            });
        }
        if let Some(inside) = rest.strip_prefix('"') {
            let end = end_of_quotes(inside)?;
            self.skip(end + 2);
            return Some(Argument {
                kind: Kind::Quoted,
                // A `\` at the end of a line joins it with the next one.
                text: inside[..end].replace("\\\n", "").into(),
            });
        }
        let mut letters = rest.char_indices();
        let mut end = rest.len();
        // `$(NAME)` and `-Da="b c"` are allowed in old files.
        while let Some((at, letter)) = letters.next() {
            match letter {
                '\\' => _ = letters.next(),
                '"' if at > 0 => {
                    let quotes = end_of_quotes(&rest[at + 1..])?;
                    letters = rest.char_indices();
                    letters.nth(rest[..at + 2 + quotes].chars().count() - 1);
                }
                '$' if rest[at..].starts_with("$(") => {
                    let close = at + rest[at..].find(')')?;
                    letters = rest.char_indices();
                    letters.nth(rest[..=close].chars().count() - 1);
                }
                '(' | ')' | '#' | '"' => {
                    end = at;
                    break;
                }
                _ if letter.is_whitespace() => {
                    end = at;
                    break;
                }
                _ => {}
            }
        }
        (end > 0).then(|| Argument {
            kind: Kind::Bare,
            text: self.skip(end).into(),
        })
    }
}

fn end_of_quotes(inside: &str) -> Option<usize> {
    let mut letters = inside.char_indices();
    while let Some((at, letter)) = letters.next() {
        match letter {
            '\\' => _ = letters.next(),
            '"' => return Some(at),
            _ => {}
        }
    }
    None
}

/// What is inside `[==[...]==]`, and the length of all of it.
fn bracket(text: &str) -> Option<(&str, usize)> {
    let inside = text.strip_prefix('[')?;
    let count = inside.len() - inside.trim_start_matches('=').len();
    let start = inside[count..].strip_prefix('[')?;
    let close = format!("]{}]", "=".repeat(count));
    let end = start.find(&close)?;
    let length = text.len() - start.len() + end + close.len();
    // An end of line just after the start is not a part of it.
    let inside = &start[..end];
    Some((inside.strip_prefix('\n').unwrap_or(inside), length))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(text: &str) -> Vec<String> {
        let (found, lost) = commands(text);
        assert_eq!(lost, []);
        let found = found.iter().map(|command| {
            let arguments = command.arguments.iter().map(|one| match one.kind {
                Kind::Bare => one.text.to_string(),
                Kind::Quoted => format!("\"{}\"", one.text),
                Kind::Bracket => format!("[[{}]]", one.text),
                Kind::Open | Kind::Close => one.text.to_string(),
            });
            let arguments = arguments.collect::<Vec<_>>().join("|");
            format!("{} {}: {arguments}", command.line, command.name)
        });
        found.collect()
    }

    #[test]
    fn arguments() {
        let text = "# comment (\nSET ( A b.c \"c d\" ${E} ) #[[ set(\n]] add(x)\n\
            if(NOT (A AND \"B)\") OR C)\nset(A [=[\n${B} ]] ]=] # a )\n b\\ c;d \\\"e)\nend()";
        let expected = [
            "2 set: A|b.c|\"c d\"|${E}",
            "3 add: x",
            "4 if: NOT|(|A|AND|\"B)\"|)|OR|C",
            "5 set: A|[[${B} ]] ]]|b\\ c;d|\\\"e",
            "8 end: ",
        ];
        assert_eq!(show(text), expected);
    }

    #[test]
    fn old_arguments() {
        assert_eq!(
            show("a(-DB=\"c d\"e $(F G) \"h\\\ni\")"),
            ["1 a: -DB=\"c d\"e|$(F G)|\"hi\""]
        );
    }

    #[test]
    fn what_is_not_understood() {
        let (found, lost) = commands("set(A)\nhello world\nset(B\n");
        assert_eq!(found.len(), 1);
        assert_eq!(lost, [2, 3]);
    }
}
