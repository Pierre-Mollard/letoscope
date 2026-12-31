//! A text of a Makefile before its variables are replaced: `$(CC) -c $(patsubst %.o,%.c,$@)`.

use std::rc::Rc;

/// The parts of a text, in order.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Template {
    pub parts: Vec<Part>,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Part {
    Literal(Rc<str>),
    /// `$(NAME)`, `$@` or `$(NAME_$(OTHER))`
    Variable(Template),
    /// `$(NAME:%.o=%.c)`
    Replaced {
        name: Template,
        from: Template,
        to: Template,
    },
    /// `$(filter a b,$(NAME))`
    Call {
        function: Function,
        arguments: Vec<Template>,
        /// What is between the parentheses, as it is written.
        text: Rc<str>,
    },
}

macro_rules! functions {
    ($($variant:ident $name:literal $most:literal,)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) enum Function {
            $($variant,)*
        }

        impl Function {
            fn find(name: &str) -> Option<Self> {
                match name {
                    $($name => Some(Self::$variant),)*
                    _ => None,
                }
            }

            /// The commas after this number of arguments are part of the last one.
            fn most_arguments(self) -> usize {
                match self {
                    $(Self::$variant => $most,)*
                }
            }

            pub fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)*
                }
            }
        }
    };
}

functions! {
    Abspath "abspath" 1,
    AddPrefix "addprefix" 2,
    AddSuffix "addsuffix" 2,
    And "and" 0xffff,
    BaseName "basename" 1,
    Call "call" 0xffff,
    Dir "dir" 1,
    Error "error" 1,
    Eval "eval" 1,
    File "file" 2,
    Filter "filter" 2,
    FilterOut "filter-out" 2,
    FindString "findstring" 2,
    FirstWord "firstword" 1,
    Flavor "flavor" 1,
    Foreach "foreach" 3,
    If "if" 3,
    Info "info" 1,
    Join "join" 2,
    LastWord "lastword" 1,
    NotDir "notdir" 1,
    Or "or" 0xffff,
    Origin "origin" 1,
    PatSubst "patsubst" 3,
    RealPath "realpath" 1,
    Shell "shell" 1,
    Sort "sort" 1,
    Strip "strip" 1,
    Subst "subst" 3,
    Suffix "suffix" 1,
    Value "value" 1,
    Warning "warning" 1,
    Wildcard "wildcard" 1,
    WordNumber "word" 2,
    WordList "wordlist" 3,
    Words "words" 1,
}

impl Template {
    /// Whether a text written in it, or the name of one of its variables, is like that.
    pub fn has(&self, is_text: &impl Fn(&str) -> bool, is_name: &impl Fn(&str) -> bool) -> bool {
        self.parts.iter().any(|part| match part {
            Part::Literal(text) => is_text(text),
            Part::Variable(name) | Part::Replaced { name, .. } => name.has(is_name, is_name),
            Part::Call { arguments, .. } => arguments.iter().any(|one| one.has(is_text, is_name)),
        })
    }
    pub fn read(text: &str) -> Self {
        let mut parts = Vec::new();
        let mut literal = String::new();
        let mut rest = text;
        while let Some(at) = rest.find('$') {
            literal += &rest[..at];
            rest = &rest[at + 1..];
            let Some(first) = rest.chars().next() else {
                break;
            };
            if first == '$' {
                literal.push('$');
                rest = &rest[1..];
                continue;
            }
            if !literal.is_empty() {
                parts.push(Part::Literal(std::mem::take(&mut literal).into()));
            }
            let inside;
            (inside, rest) = match first {
                '(' | '{' => split_closed(rest),
                _ => rest.split_at(first.len_utf8()),
            };
            parts.push(Part::read(inside));
        }
        literal += rest;
        if !literal.is_empty() {
            parts.push(Part::Literal(literal.into()));
        }
        Self { parts }
    }

    /// The text, when nothing has to be replaced in it.
    pub fn literal(&self) -> Option<Rc<str>> {
        match &self.parts[..] {
            [] => Some("".into()),
            [Part::Literal(text)] => Some(text.clone()),
            _ => None,
        }
    }

    /// Whether the text itself uses this variable. What its variables contain isn't looked at.
    pub fn mentions(&self, variable: &str) -> bool {
        self.parts.iter().any(|part| match part {
            Part::Literal(_) => false,
            Part::Variable(name) => {
                name.literal().is_some_and(|name| &*name == variable) || name.mentions(variable)
            }
            Part::Replaced { name, from, to } => {
                name.literal().is_some_and(|name| &*name == variable)
                    || [name, from, to].iter().any(|one| one.mentions(variable))
            }
            Part::Call { arguments, .. } => arguments.iter().any(|one| one.mentions(variable)),
        })
    }
}

impl Part {
    /// Reads what is between the parentheses.
    fn read(inside: &str) -> Self {
        let end = inside.find(|one: char| !(one.is_ascii_lowercase() || one == '-'));
        if let Some(end) = end
            && inside[end..].starts_with(char::is_whitespace)
            && let Some(function) = Function::find(&inside[..end])
        {
            let text = inside[end..].trim_start();
            let arguments = split_arguments(text, function.most_arguments());
            return Self::Call {
                function,
                arguments: arguments.into_iter().map(Template::read).collect(),
                text: inside.into(),
            };
        }
        if let Some(colon) = find_outside(inside, ':')
            && let Some(equal) = find_outside(&inside[colon + 1..], '=')
        {
            let (from, to) = inside[colon + 1..].split_at(equal);
            return Self::Replaced {
                name: Template::read(&inside[..colon]),
                from: Template::read(from),
                to: Template::read(&to[1..]),
            };
        }
        Self::Variable(Template::read(inside))
    }
}

/// Cuts `(a $(b) c) d` into `a $(b) c` and ` d`. Only the brackets of the same kind are counted. When
/// it is never closed, it goes to the end.
fn split_closed(text: &str) -> (&str, &str) {
    let (open, close) = match text.as_bytes()[0] {
        b'(' => (b'(', b')'),
        _ => (b'{', b'}'),
    };
    let mut depth = 0;
    for (at, byte) in text.bytes().enumerate() {
        if byte == open {
            depth += 1;
        } else if byte == close {
            depth -= 1;
            if depth == 0 {
                return (&text[1..at], &text[at + 1..]);
            }
        }
    }
    (&text[1..], "")
}

/// The first place of an ASCII character that is not inside brackets.
pub(crate) fn find_outside(text: &str, wanted: char) -> Option<usize> {
    // Most lines don't have it at all, and some are very long.
    let first = text.find(wanted)?;
    let wanted = wanted as u8;
    let depth_of = |text: &str| {
        let open = text.bytes().filter(|one| matches!(one, b'(' | b'{'));
        let closed = text.bytes().filter(|one| matches!(one, b')' | b'}'));
        open.count() as isize - closed.count() as isize
    };
    let mut depth = depth_of(&text[..first]);
    for (at, one) in text.bytes().enumerate().skip(first) {
        match one {
            _ if one == wanted && depth == 0 => return Some(at),
            b'(' | b'{' => depth += 1,
            b')' | b'}' => depth -= 1,
            _ => {}
        }
    }
    None
}

fn split_arguments(text: &str, most: usize) -> Vec<&str> {
    let mut arguments = Vec::new();
    let mut rest = text;
    while arguments.len() + 1 < most
        && let Some(comma) = find_outside(rest, ',')
    {
        arguments.push(&rest[..comma]);
        rest = &rest[comma + 1..];
    }
    arguments.push(rest);
    arguments
}

#[cfg(test)]
mod tests {
    use super::*;

    fn literal(text: &str) -> Template {
        Template {
            parts: vec![Part::Literal(text.into())],
        }
    }

    #[test]
    fn variables() {
        let found = Template::read("a$$b $(CC) ${X_$(Y)}$@");
        let inner = Template {
            parts: vec![Part::Literal("X_".into()), Part::Variable(literal("Y"))],
        };
        let expected = [
            Part::Literal("a$b ".into()),
            Part::Variable(literal("CC")),
            Part::Literal(" ".into()),
            Part::Variable(inner),
            Part::Variable(literal("@")),
        ];
        assert_eq!(found.parts, expected);
        assert_eq!(Template::read("a$$b").literal().as_deref(), Some("a$b"));
    }

    #[test]
    fn functions() {
        let found = Template::read("$(filter a (b,c) d,$(X))$(X:%.o=%.c)$(shell a,b)$(sort)");
        let [
            Part::Call {
                function,
                arguments,
                text,
            },
            Part::Replaced { name, from, to },
            Part::Call {
                arguments: command, ..
            },
            Part::Variable(sort),
        ] = &found.parts[..]
        else {
            panic!("{found:?}");
        };
        assert_eq!(*function, Function::Filter);
        assert_eq!(&**text, "filter a (b,c) d,$(X)");
        assert_eq!(arguments[0], literal("a (b,c) d"));
        assert_eq!(arguments[1].parts, [Part::Variable(literal("X"))]);
        assert_eq!(
            (name, from, to),
            (&literal("X"), &literal("%.o"), &literal("%.c"))
        );
        assert_eq!(command[..], [literal("a,b")]);
        // Without a space, it is the name of a variable.
        assert_eq!(*sort, literal("sort"));
    }
}
