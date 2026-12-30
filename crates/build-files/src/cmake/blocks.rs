//! Puts the commands of a file inside the `if`, the loops and the functions around them.

use std::rc::Rc;

use super::syntax::{Argument, Command};

#[derive(Clone, Debug)]
pub(super) enum Block {
    Command(Command),
    /// Each side with its test, and its line. There is none for `else`.
    If(Vec<(Option<Command>, Rc<[Block]>)>),
    ForEach(Command, Rc<[Block]>),
    While(Command, Rc<[Block]>),
    Function(Rc<Function>),
    /// `block()`: its variables are only there.
    Scope(Command, Rc<[Block]>),
}

/// `function(name a b)`, or a macro.
#[derive(Debug)]
pub(super) struct Function {
    pub name: Rc<str>,
    /// The names of its arguments.
    pub parameters: Vec<Rc<str>>,
    pub is_macro: bool,
    pub body: Rc<[Block]>,
    /// It looks at `ARGC`, `ARGV0`...
    pub has_numbers: bool,
}

/// Whether a function looks at the number of its arguments, or at one of them by its number.
fn has_numbers(blocks: &[Block]) -> bool {
    let is_number = |one: &Argument| {
        let mut ends = one
            .text
            .match_indices("ARG")
            .map(|(at, _)| &one.text[at + 3..]);
        ends.any(|end| {
            let number = end.strip_prefix('V').and_then(|end| end.chars().next());
            end.starts_with('C') || number.is_some_and(|one| one.is_ascii_digit() || one == '$')
        })
    };
    let has = |command: &Command| command.arguments.iter().any(is_number);
    blocks.iter().any(|block| match block {
        Block::Command(command) => has(command),
        Block::If(sides) => {
            let mut sides = sides.iter();
            sides.any(|(test, side)| test.as_ref().is_some_and(has) || has_numbers(side))
        }
        Block::ForEach(command, body) | Block::While(command, body) => {
            has(command) || has_numbers(body)
        }
        Block::Scope(_, body) => has_numbers(body),
        Block::Function(_) => false,
    })
}

pub(super) fn blocks(commands: Vec<Command>) -> Rc<[Block]> {
    let mut commands = commands.into_iter().peekable();
    let mut all = Vec::new();
    // What ends nothing is ignored.
    while commands.peek().is_some() {
        all.extend(inside(&mut commands, &[]).0);
    }
    all.into()
}

type Commands = std::iter::Peekable<std::vec::IntoIter<Command>>;

/// The blocks until one of the ends, and this end.
fn inside(commands: &mut Commands, ends: &[&str]) -> (Vec<Block>, Option<Command>) {
    let mut found = Vec::new();
    while let Some(command) = commands.next() {
        if ends.contains(&&*command.name) {
            return (found, Some(command));
        }
        let block = match &*command.name {
            "if" => {
                let mut sides = Vec::new();
                let mut test = Some(command);
                loop {
                    let (side, end) = inside(commands, &["elseif", "else", "endif"]);
                    let next = end.filter(|end| &*end.name != "endif");
                    sides.push((test, side.into()));
                    let Some(next) = next else {
                        break;
                    };
                    test = Some(next).filter(|next| &*next.name == "elseif");
                }
                Block::If(sides)
            }
            "foreach" => Block::ForEach(command, inside(commands, &["endforeach"]).0.into()),
            "while" => Block::While(command, inside(commands, &["endwhile"]).0.into()),
            "block" => Block::Scope(command, inside(commands, &["endblock"]).0.into()),
            "function" | "macro" => {
                let is_macro = &*command.name == "macro";
                let end = if is_macro { "endmacro" } else { "endfunction" };
                let (body, _) = inside(commands, &[end]);
                let mut names = command
                    .arguments
                    .iter()
                    .map(|one: &Argument| one.text.clone());
                let Some(name) = names.next() else {
                    continue;
                };
                Block::Function(Rc::new(Function {
                    name: name.to_ascii_lowercase().into(),
                    parameters: names.collect(),
                    is_macro,
                    has_numbers: has_numbers(&body),
                    body: body.into(),
                }))
            }
            "elseif" | "else" | "endif" | "endforeach" | "endwhile" | "endfunction"
            | "endmacro" | "endblock" => continue,
            _ => Block::Command(command),
        };
        found.push(block);
    }
    (found, None)
}

/// The folders of the `add_subdirectory` whose names are written.
pub(super) fn added_folders(blocks: &[Block], found: &mut Vec<Rc<str>>) {
    for block in blocks {
        match block {
            Block::Command(command) if &*command.name == "add_subdirectory" => {
                let name = command.arguments.first().map(|one| one.text.clone());
                found.extend(name.filter(|name| !name.contains('$')));
            }
            Block::If(sides) => {
                sides
                    .iter()
                    .for_each(|(_, side)| added_folders(side, found));
            }
            Block::ForEach(_, body) | Block::While(_, body) | Block::Scope(_, body) => {
                added_folders(body, found);
            }
            _ => {}
        }
    }
}

/// The functions of a file, outside of any other one.
pub(super) fn functions(blocks: &[Block], found: &mut Vec<Rc<Function>>) {
    for block in blocks {
        match block {
            Block::Function(function) => found.push(function.clone()),
            Block::If(sides) => sides.iter().for_each(|(_, side)| functions(side, found)),
            _ => {}
        }
    }
}
