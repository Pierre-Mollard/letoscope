//! The functions, types and global variables of a file.
//!
//! - `flow` puts the `#if` aside: the code becomes blocks, with the paths between them.
//! - `reader` follows these paths, and cuts the code into declarations.
//! - `classify` and `declarator` decide what each declaration declares.

mod assumptions;
mod classify;
mod declarator;
pub(crate) mod flow;
mod node;
mod reader;
pub(crate) mod words;

use std::ops::Range;

use flow::Flow;

use crate::code::Code;
use crate::condition::Condition;
use crate::directive::Directives;
use crate::hash::{HashMap, HashSet};
use crate::mark::Mark;
use crate::problem::Problem;
use crate::source::Source;
use crate::token::Token;

/// What a file declares and defines outside its functions.
#[derive(Debug, Default)]
pub struct Declarations {
    /// In the order of the file.
    pub list: Vec<Declaration>,
    pub problems: Vec<Problem>,
    /// Code that is only a part of something in another file. In order.
    pub fragments: Vec<Fragment>,
}

/// The start of a file made to be included in the middle of another one: the code of a function, whose head is in the other
/// file, or some values of a table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fragment {
    /// With its braces.
    pub range: Range<usize>,
    /// Statements, and not values.
    pub is_code: bool,
}

#[derive(Clone, Debug)]
pub struct Declaration {
    pub kind: DeclarationKind,
    /// `None` for a struct, a union or an enum without a name.
    pub name: Option<Token>,
    /// The name, when a macro makes it from the word at `name`: `sys_read` from `read`.
    pub full_name: Option<Box<str>>,
    /// False when it only announces something defined elsewhere.
    pub defined: bool,
    pub is_static: bool,
    /// `__attribute__((weak))`: another definition with the same name takes its place, if there is
    /// one in the program.
    pub is_weak: bool,
    /// `__attribute__((alias("name")))`: this is only another name for `name`, which is defined in
    /// the same file.
    pub alias: Option<Box<str>>,
    /// When the code is compiled. The same name can be there several times, when the `#if` around
    /// or inside it give different declarations.
    pub condition: Condition,
    /// The offsets of the whole declaration, from its first word.
    pub range: Range<usize>,
    /// The offsets of the code of a function, or of the content of a type, with the braces.
    pub body: Option<Range<usize>>,
    /// The indexes of the tokens that describe it, without the attributes, the first value and
    /// the content of the braces.
    pub text: Vec<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DeclarationKind {
    Function,
    Variable,
    Typedef,
    Struct,
    Union,
    Enum,
    /// `RED` in `enum color { RED }`.
    EnumValue,
    /// A macro used outside the functions. What it declares is not known here.
    MacroUse,
}

impl Declaration {
    /// `NAME(int, b);` can be a macro, even if it looks like a function without a type. So can
    /// `int NAME(b);`.
    pub(crate) fn can_be_macro(&self, code: Code) -> bool {
        self.name.is_some_and(|name| {
            let is_first = self.range.start == name.start();
            is_first || code.is_upper(code.index_at(name.start()))
        })
    }

    /// Where to show it: its name, or its start when it has none.
    pub fn offset(&self) -> usize {
        self.name.map_or(self.range.start, |name| name.start())
    }
}

impl Declarations {
    pub fn read(source: &Source, tokens: &[Token], directives: &Directives) -> Self {
        let code = Code { source, tokens };
        Self::read_flow(code, directives, &Flow::new(code, directives))
    }

    pub(crate) fn read_flow(code: Code, directives: &Directives, flow: &Flow) -> Self {
        let mut declarations = reader::read(code, directives, flow);
        declarations.follow_typedefs(code);
        declarations.follow_typeof(code);
        declarations
    }

    /// After `typedef int foo_t(int);`, `foo_t f;` declares a function.
    fn follow_typedefs(&mut self, code: Code) {
        let mut functions = HashSet::default();
        for declaration in &mut self.list {
            let Some(name) = declaration.name else {
                continue;
            };
            match (declaration.kind, &declaration.text[..]) {
                (DeclarationKind::Typedef, text) => {
                    let start = |index: usize| code.tokens[index].start();
                    let place = text.iter().position(|&index| start(index) == name.start());
                    let after = place.and_then(|place| text.get(place + 1));
                    if after.is_some_and(|&after| code.is(after, "(")) {
                        functions.insert(code.source.text(&name));
                    }
                }
                (DeclarationKind::Variable, &[.., model, last])
                    if !functions.is_empty()
                        && code.tokens[last].start() == name.start()
                        && functions.contains(&code.text(model)) =>
                {
                    declaration.kind = DeclarationKind::Function;
                    declaration.defined = false;
                }
                _ => {}
            }
        }
    }

    /// `extern typeof(a) b;` declares a function when `a` is one. When nothing in the file says
    /// what `a` is, `extern typeof(a) a;` only uses it.
    fn follow_typeof(&mut self, code: Code) {
        let mut copies = Vec::new();
        for (number, declaration) in self.list.iter().enumerate() {
            if declaration.kind == DeclarationKind::Variable
                && let Some(model) = copied_type(code, declaration)
            {
                copies.push((number, code.text(model)));
            }
        }
        if copies.is_empty() {
            return;
        }
        let mut kinds = HashMap::default();
        let mut copies = copies.into_iter().peekable();
        let mut is_useless = vec![false; self.list.len()];
        for (number, declaration) in self.list.iter_mut().enumerate() {
            let Some(name) = declaration.name else {
                continue;
            };
            if let Some((_, model)) = copies.next_if(|copy| copy.0 == number) {
                match kinds.get(&model) {
                    Some(DeclarationKind::Function) => {
                        declaration.kind = DeclarationKind::Function;
                        declaration.defined = false;
                    }
                    Some(_) => {}
                    None => is_useless[number] = model == code.source.text(&name),
                }
            }
            if matches!(
                declaration.kind,
                DeclarationKind::Function | DeclarationKind::Variable
            ) && !is_useless[number]
            {
                kinds.insert(code.source.text(&name), declaration.kind);
            }
        }
        let mut is_useless = is_useless.into_iter();
        self.list.retain(|_| !is_useless.next().unwrap_or(false));
    }
}

/// `a` in `extern typeof(a) b;`
fn copied_type(code: Code, declaration: &Declaration) -> Option<usize> {
    let [.., word, open, model, close, name] = declaration.text[..] else {
        return None;
    };
    let is_same = code.mark(word) == Mark::TypeOf
        && code.is(open, "(")
        && code.is_word(model)
        && !code.mark(model).is_keyword()
        && code.is(close, ")")
        && declaration
            .name
            .is_some_and(|known| known.start() == code.tokens[name].start());
    is_same.then_some(model)
}
