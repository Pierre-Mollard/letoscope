//! The functions, types and global variables of a file.
//!
//! - `flow` puts the `#if` aside: the code becomes blocks, with the paths between them.
//! - `reader` follows these paths, and cuts the code into declarations.
//! - `classify` and `declarator` decide what each declaration declares.

mod assumptions;
mod classify;
mod declarator;
mod flow;
mod node;
mod reader;
mod words;

use std::ops::Range;

use crate::code::Code;
use crate::condition::Condition;
use crate::directive::Directives;
use crate::problem::Problem;
use crate::source::Source;
use crate::token::Token;

/// What a file declares and defines outside its functions.
#[derive(Debug, Default)]
pub struct Declarations {
    /// In the order of the file.
    pub list: Vec<Declaration>,
    pub problems: Vec<Problem>,
}

#[derive(Clone, Debug)]
pub struct Declaration {
    pub kind: DeclarationKind,
    /// `None` for a struct, a union or an enum without a name.
    pub name: Option<Token>,
    /// False when it only announces something defined elsewhere.
    pub defined: bool,
    pub is_static: bool,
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
    /// A macro used outside the functions. What it declares is not known here.
    MacroUse,
}

impl Declaration {
    /// Where to show it: its name, or its start when it has none.
    pub fn offset(&self) -> usize {
        self.name.map_or(self.range.start, |name| name.start)
    }
}

impl Declarations {
    pub fn read(source: &Source, tokens: &[Token], directives: &Directives) -> Self {
        reader::read(Code { source, tokens }, directives)
    }
}
