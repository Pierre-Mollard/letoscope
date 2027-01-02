//! What is known at one place of the code. It is copied at each `#if`, so that every side starts
//! from the same place.

use super::UseKind;
use super::record::Recorder;
use crate::code::Shape;

#[derive(Clone)]
pub(super) struct State {
    /// The group of declarations being read.
    pub region: Option<usize>,
    /// The open brackets. The first one is the declaration itself.
    pub frames: Vec<Frame>,
    /// By increasing depth.
    pub locals: Vec<Local>,
    /// The statements that are not finished, when the end of one of them matters.
    pub unfinished: Vec<Unfinished>,
    /// The `if`, `do`... whose end isn't read. Only when the mistakes are asked.
    pub statements: Vec<Header>,
    /// The last token ends a statement.
    pub after_statement: bool,
    /// The `while` that comes is the end of a `do`.
    pub after_do: bool,
    /// The last token.
    pub previous: Option<usize>,
    /// The last token ends a value: a `*` or a `(` after it doesn't start another one.
    pub after_value: bool,
    pub expected: Expected,
    /// The last closed parentheses contained the type of a cast.
    pub after_cast: bool,
    /// The last token is the name of a field.
    pub last_field: Option<usize>,
    /// The parentheses that come next belong to the name of a declaration.
    pub after_declared_name: bool,
    /// Between `struct` and its name or its content.
    pub tag: Option<Tag>,
    /// The next parentheses are the arguments of a function whose code follows.
    pub has_code: bool,
    /// Decided when the parentheses around a name were opened.
    pub decided: Option<(usize, UseKind)>,
    /// `int f(a) int a; { }`
    pub is_old_style: bool,
}

/// What a keyword says about the token after it.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Expected {
    Nothing,
    Parentheses(Kind),
    Label,
    /// After `__label__`, until the semicolon.
    Labels,
}

#[derive(Clone, Copy)]
pub(super) enum Tag {
    /// The next word is its name.
    Used(UseKind),
    /// Its content follows. The name is the index of a token.
    Defined { kind: UseKind, name: Option<usize> },
}

/// The number of a local name: see `Walker::local_names`.
pub(super) type NameId = u32;

/// The number of a set of declarations: see `LocalNames::sets`. Always 0 when they are not recorded.
pub(crate) type SetId = u32;

/// All of them are copied at each `#if`, so they are kept small.
#[derive(Clone, Copy)]
pub(super) struct Local {
    pub name: NameId,
    /// Where it is declared.
    pub set: SetId,
    /// It disappears when there are fewer open brackets than this.
    pub depth: u32,
    /// How many statements are not finished where it is declared, itself included, when it
    /// disappears at the end of one of them. 0 for the others.
    pub scope: u16,
    pub kind: LocalKind,
}

// The time to read a project depends on it.
const _: () = assert!(size_of::<Local>() == 16);

#[derive(Clone, Copy, PartialEq)]
pub(super) enum LocalKind {
    Variable,
    Type,
    /// A function inside another one: a GNU extension.
    Function,
    /// `extern int a;`: the name is not local anymore.
    Global,
}

/// A statement that is not finished.
#[derive(Clone, Copy)]
pub(super) struct Unfinished {
    /// The number of open brackets around it.
    pub depth: usize,
    pub kind: UnfinishedKind,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum UnfinishedKind {
    /// A `for`, or a function inside another one: it has its own names.
    Scope,
    /// `else` can follow.
    If,
    /// `while` follows.
    Do,
}

/// The start of a statement that contains another one.
#[derive(Clone, Copy)]
pub(super) struct Header {
    /// The number of open brackets around it.
    pub depth: usize,
    pub kind: HeaderKind,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum HeaderKind {
    If,
    Do,
    /// Nothing comes after what it contains: a `for`, an `else`...
    Other,
}

impl Local {
    pub fn is_type(&self) -> bool {
        self.kind == LocalKind::Type
    }
}

/// An open bracket.
#[derive(Clone)]
pub(super) struct Frame {
    pub kind: Kind,
    pub mode: Mode,
    /// The index of the name of the field that receives the value.
    pub field: Option<usize>,
    /// The number of `?` without their `:`. In assembly, the number of `:`.
    pub questions: usize,
    /// In a declaration.
    pub is_extern: bool,
    pub is_typedef: bool,
    /// The number of brackets around the content of the innermost block: that of a function, or
    /// one inside it.
    pub block: Option<usize>,
    /// For an attribute, what was known before it.
    pub before: Option<Before>,
}

/// An attribute can be anywhere: what follows it is read as if it wasn't there.
#[derive(Clone, Copy)]
pub(super) struct Before {
    previous: Option<usize>,
    after_value: bool,
    after_declared_name: bool,
    tag: Option<Tag>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Kind {
    /// Outside everything.
    File,
    /// Statements.
    Block,
    /// The content of a struct or a union.
    Fields,
    EnumValues,
    /// The braces of a value.
    Values,
    /// The arguments of a function that is declared.
    Parameters {
        /// Its code follows: the names are its local variables.
        has_code: bool,
    },
    ForHead,
    /// After `if`, `while` or `switch`: a statement follows.
    Condition,
    /// Parentheses in an expression.
    Group {
        /// A call follows them: `(*f)(a)`.
        is_called: bool,
    },
    /// A type between parentheses.
    Cast,
    SizeOf,
    /// `typeof(...)`
    TypeOf,
    Arguments(Callee),
    Index,
    /// The parentheses in `int (*a)(void)`.
    Declarator,
    Assembly,
    /// Attributes.
    Ignored(Shape),
}

/// What is called, when it changes how the arguments are read.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Callee {
    Any,
    /// `offsetof(type, field)`
    OffsetOf {
        is_first: bool,
    },
    /// `va_arg(list, type)`
    VaArg {
        is_first: bool,
    },
    /// `_Generic(a, type: b)`
    Generic,
    /// A macro that defines a function: the names are its arguments.
    Definition {
        is_first: bool,
    },
}

/// Where the reading is inside a bracket.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Mode {
    /// Before a statement, a declaration or an argument.
    Start,
    /// In a declaration, before the end of the type.
    BeforeType,
    /// In a declaration, before the name.
    BeforeName,
    AfterName,
    /// The value of a declaration: a comma ends it.
    DeclaredValue,
    Expression,
}

impl Kind {
    pub fn shape(self) -> Option<Shape> {
        match self {
            Self::File => None,
            Self::Block | Self::Fields | Self::EnumValues | Self::Values => Some(Shape::Curly),
            Self::Index => Some(Shape::Square),
            Self::Ignored(shape) => Some(shape),
            _ => Some(Shape::Round),
        }
    }
}

impl Frame {
    pub fn new(kind: Kind) -> Self {
        let mode = match kind {
            Kind::Group { .. } | Kind::Condition | Kind::Index | Kind::Assembly => Mode::Expression,
            Kind::Cast => Mode::BeforeType,
            Kind::Declarator => Mode::BeforeName,
            _ => Mode::Start,
        };
        Self {
            kind,
            mode,
            field: None,
            questions: 0,
            is_extern: false,
            is_typedef: false,
            block: None,
            before: None,
        }
    }
}

impl State {
    pub fn new(region: Option<usize>) -> Self {
        Self {
            region,
            frames: vec![Frame::new(Kind::File)],
            locals: Vec::new(),
            unfinished: Vec::new(),
            statements: Vec::new(),
            after_statement: false,
            after_do: false,
            previous: None,
            after_value: false,
            expected: Expected::Nothing,
            after_cast: false,
            last_field: None,
            after_declared_name: false,
            tag: None,
            has_code: false,
            decided: None,
            is_old_style: false,
        }
    }

    pub fn top(&mut self) -> &mut Frame {
        self.frames
            .last_mut()
            .expect("the first one is never removed")
    }

    pub fn kind(&self) -> Kind {
        self.frames[self.frames.len() - 1].kind
    }

    pub fn kind_at(&self, at: usize) -> Kind {
        self.frames[at].kind
    }

    pub fn mode(&self) -> Mode {
        self.frames[self.frames.len() - 1].mode
    }

    pub fn set_mode(&mut self, mode: Mode) {
        self.top().mode = mode;
    }

    pub fn open_attribute(&mut self, shape: Shape) {
        let mut frame = Frame::new(Kind::Ignored(shape));
        frame.before = Some(Before {
            previous: self.previous,
            after_value: self.after_value,
            after_declared_name: self.after_declared_name,
            tag: self.tag,
        });
        self.push(frame);
    }

    /// Opens a bracket.
    pub fn push(&mut self, mut frame: Frame) {
        frame.block = if frame.kind == Kind::Block {
            Some(self.frames.len() + 1)
        } else {
            self.block()
        };
        self.frames.push(frame);
    }

    /// Whether this bracket is a call that is an argument of another one, outside the functions.
    pub fn is_in_macro_call(&self, at: usize) -> bool {
        let is_call = |frame: &Frame| matches!(frame.kind, Kind::Arguments(Callee::Any));
        at >= 2 && self.frames[1..=at].iter().all(is_call)
    }

    /// Whether it is declared by the arguments of a macro, outside the functions.
    pub fn is_macro_argument(&self, local: &Local) -> bool {
        let first = self.frames.get(1);
        local.depth == 2 && first.is_some_and(|frame| frame.kind == Kind::Arguments(Callee::Any))
    }

    pub fn block(&self) -> Option<usize> {
        self.frames.last().and_then(|frame| frame.block)
    }

    /// Closes the last bracket of an attribute.
    pub fn close_ignored(&mut self) {
        if let Some(before) = self.frames.pop().and_then(|frame| frame.before) {
            self.previous = before.previous;
            self.after_value = before.after_value;
            self.after_declared_name = before.after_declared_name;
            self.tag = before.tag;
        }
    }

    pub fn local(&self, name: NameId) -> Option<&Local> {
        let mut locals = self.locals.iter().rev();
        let local = locals.find(|local| local.name == name);
        local.filter(|local| local.kind != LocalKind::Global)
    }

    /// Gives the set of the same name when it is already declared at this place.
    pub fn declare(&mut self, name: NameId, set: SetId, depth: usize, scope: u16) -> Option<SetId> {
        let depth = depth as u32;
        // `typedef` is before the parentheses in `typedef int (*a)(int);`.
        let mut around = self.frames.iter().rev();
        let is_type = around
            .find(|frame| frame.kind != Kind::Declarator)
            .is_some_and(|frame| frame.is_typedef);
        let mut same_depth = self
            .locals
            .iter()
            .rev()
            .take_while(|local| local.depth == depth);
        let known = same_depth.find(|local| local.name == name && local.scope == scope);
        let known = known.map(|local| local.set);
        if known.is_none() {
            self.locals.push(Local {
                name,
                set,
                depth,
                scope,
                kind: if is_type {
                    LocalKind::Type
                } else {
                    LocalKind::Variable
                },
            });
            // The parameters are declared when a deeper bracket is still open.
            if let [.., before, _] = &self.locals[..]
                && before.depth > depth
            {
                self.locals.sort_by_key(|local| local.depth);
            }
        }
        known
    }

    /// Keeps only the first `length` brackets.
    pub fn close_to(&mut self, length: usize) {
        self.frames.truncate(length);
        while self
            .locals
            .last()
            .is_some_and(|local| local.depth as usize > length)
        {
            self.locals.pop();
        }
        while self.statements.pop_if(|last| last.depth > length).is_some() {}
        let is_closed = |statement: &Unfinished| statement.depth > length;
        while self.unfinished.last().is_some_and(is_closed) {
            self.unfinished.pop();
        }
    }

    /// Takes the last header at this place.
    pub fn pop_header(&mut self) -> Option<HeaderKind> {
        let depth = self.frames.len();
        let last = self.statements.pop_if(|last| last.depth == depth);
        last.map(|last| last.kind)
    }

    /// How many statements are not finished. A file made by a machine can have more of them than what fits: the last
    /// ones are then mixed.
    pub fn scope(&self) -> u16 {
        self.unfinished.len().try_into().unwrap_or(u16::MAX)
    }

    pub fn start_scope(&mut self) {
        self.unfinished.push(Unfinished {
            depth: self.frames.len(),
            kind: UnfinishedKind::Scope,
        });
    }

    /// An `if` or a `do` only matters when it is alone in a scope: `for (...) if (a) b;`
    pub fn start_in_scope(&mut self, kind: UnfinishedKind) {
        let depth = self.frames.len();
        if self.is_in_statement() {
            self.unfinished.push(Unfinished { depth, kind });
        }
    }

    /// Whether another statement contains the one being read, without brackets around it.
    pub fn is_in_statement(&self) -> bool {
        let last = self.unfinished.last();
        last.is_some_and(|last| last.depth == self.frames.len())
    }

    /// At the end of a statement, ends those that contain it.
    pub fn end_statement(&mut self, before_else: bool, before_while: bool) {
        while self.is_in_statement()
            && let Some(last) = self.unfinished.pop()
        {
            match last.kind {
                UnfinishedKind::If if before_else => return,
                UnfinishedKind::Do if before_while => return,
                UnfinishedKind::If | UnfinishedKind::Do => {}
                UnfinishedKind::Scope => {
                    let scope = self.scope();
                    self.locals.retain(|local| local.scope <= scope);
                }
            }
        }
    }

    /// A new declaration or a new statement.
    pub fn restart(&mut self) {
        let top = self.top();
        top.mode = Mode::Start;
        top.field = None;
        top.questions = 0;
        top.is_extern = false;
        top.is_typedef = false;
        self.after_value = false;
        self.tag = None;
        self.expected = Expected::Nothing;
    }

    /// After an `#if`, continues with the first side, but keeps the local names of all of them.
    pub fn merge(self, other: Self, recorder: &mut Recorder) -> Self {
        // One side can have left the declaration where the other one still is.
        if self.region != other.region {
            return if self.region > other.region {
                self
            } else {
                other
            };
        }
        let mut merged = self;
        let length = merged.locals.len();
        let is_same = |(one, two): &(&Local, &Local)| {
            one.name == two.name && one.depth == two.depth && one.scope == two.scope
        };
        let common = merged.locals.iter().zip(&other.locals);
        let common = common.take_while(is_same).count();
        for (one, other) in merged.locals[..common].iter_mut().zip(&other.locals) {
            one.set = recorder.join(one.set, other.set);
        }
        for local in other.locals.into_iter().skip(common) {
            let known = merged.locals[common..length].iter_mut().find(|known| {
                known.depth == local.depth && known.name == local.name && known.scope == local.scope
            });
            if let Some(known) = known {
                known.set = recorder.join(known.set, local.set);
            } else if local.depth as usize <= merged.frames.len() {
                merged.locals.push(local);
            }
        }
        if merged.locals.len() > length {
            merged.locals.sort_by_key(|local| local.depth);
        }
        merged
    }
}
