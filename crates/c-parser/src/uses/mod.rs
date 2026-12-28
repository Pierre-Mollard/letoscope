//! What the code uses: calls, types, macros, variables, and functions passed as values.
//!
//! - `state` is what is known at one place of the code: open brackets, local names...
//! - `walker` reads the tokens in order, and updates the state.
//! - `ahead` answers questions about what follows a token.
//! - `record` keeps the local names, when they are asked.
//! - `check` finds what no compiler accepts, when it is asked.

mod ahead;
mod check;
mod record;
mod state;
mod walker;

use crate::saved_enum;
use std::ops::Range;

pub(crate) use record::LocalNames;
pub(crate) use state::SetId;

use crate::code::Code;
use crate::declaration::Declarations;
use crate::declaration::flow::Flow;
use crate::directive::Directives;
use crate::file::Asked;
use crate::mistake::Mistake;
use crate::problem::Problem;
use crate::source::Source;
use crate::token::Token;

/// The names that the declarations of a file use, inside and outside its functions.
#[derive(Debug, Default)]
pub struct Uses {
    /// In the order of the file.
    pub list: Vec<Use>,
    /// What the definitions of the macros use. The parameters are left out.
    pub in_macros: Vec<Use>,
    pub problems: Vec<Problem>,
    /// Where the arguments of `TRACE_EVENT(name, ARGS(int a), ...)` are used in the same call. They
    /// are not in the list, as the other local names. In order.
    pub(crate) macro_arguments: Vec<usize>,
    /// Nothing when they are not asked.
    pub(crate) locals: LocalNames,
    /// The same.
    pub(crate) mistakes: Vec<Mistake>,
}

/// One name, at one place. Where it is defined is not known: it can be in another file.
///
/// The local names are left out, except to call a function through one of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Use {
    pub name: Token,
    /// The name, when a macro makes it from the word at `name`: `sys_read` from `read`.
    pub full_name: Option<Box<str>>,
    pub kind: UseKind,
    /// The field that receives the value: `read` for `my_read` in `.read = my_read`.
    pub field: Option<Token>,
    /// A local variable or a parameter.
    pub is_local: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum UseKind {
    /// `f(a)`: a function, a macro, or a variable of another file that points to a function.
    Call,
    /// `(*f)(a)`, `f[i](a)`, or `f(a)` when `f` is a variable of this file: which function is
    /// reached is not known.
    PointerCall,
    /// `a->f(b)`: the name is the one of the field.
    FieldCall,
    /// A variable, a function that is not called, a value of an enum, or a macro.
    Value,
    /// The name of a type, without `struct`, `union` or `enum` before it.
    Type,
    Struct,
    Union,
    Enum,
    /// A word that has no place in C, so a macro: `__init` in `static int __init f(void)`.
    Macro,
    /// `sizeof(a)`: nothing here says which one it is.
    ValueOrType,
}

impl Uses {
    pub fn read(
        source: &Source,
        tokens: &[Token],
        directives: &Directives,
        declarations: &Declarations,
    ) -> Self {
        let code = Code { source, tokens };
        let flow = Flow::new(code, directives);
        Self::read_flow(code, &flow, declarations, Asked::Nothing)
    }

    pub(crate) fn read_flow(
        code: Code,
        flow: &Flow,
        declarations: &Declarations,
        asked: Asked,
    ) -> Self {
        walker::read(code, flow, declarations, asked)
    }

    /// The uses in a part of the file, such as the range or the body of a declaration.
    pub fn within(&self, range: &Range<usize>) -> &[Use] {
        within(&self.list, range)
    }

    /// The same for the definitions of the macros: `range` is the one of a `#define`.
    pub fn within_macro(&self, range: &Range<usize>) -> &[Use] {
        within(&self.in_macros, range)
    }
}

fn within<'u>(list: &'u [Use], range: &Range<usize>) -> &'u [Use] {
    let at = |offset| list.partition_point(|used| used.name.start() < offset);
    &list[at(range.start)..at(range.end).max(at(range.start))]
}

saved_enum!(UseKind {
    Call = 0,
    PointerCall = 1,
    FieldCall = 2,
    Value = 3,
    Type = 4,
    Struct = 5,
    Union = 6,
    Enum = 7,
    Macro = 8,
    ValueOrType = 9,
});
