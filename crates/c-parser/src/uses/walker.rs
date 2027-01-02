//! Reads the code in order, with both sides of each `#if`, and records the names it uses.
//!
//! Each token is read once. At an `#if`, every side starts from the same state, then the reading
//! continues with the state of the first one.

use std::borrow::Cow;
use std::ops::Range;

use super::check::Checker;
use super::record::{AtCursor, Recorder};
use super::state::*;
use super::{Use, UseKind, Uses};
use crate::code::{Bracket, Code, Shape};
use crate::cursor::{self, Around, CURSOR};
use crate::declaration::flow::{Flow, Place, Side, Step};
use crate::declaration::words;
use crate::declaration::{Declaration, DeclarationKind, Declarations};
use crate::file::Asked;
use crate::hash::{HashMap, HashSet};
use crate::mark::Mark;
use crate::problem::{Problem, ProblemKind};
use crate::token::TokenKind;

pub(super) fn read(code: Code, flow: &Flow, declarations: &Declarations, asked: Asked) -> Uses {
    let mut walker = Walker {
        code,
        flow,
        regions: regions(declarations),
        names: HashMap::default(),
        bodies: HashSet::default(),
        typedefs: HashSet::default(),
        functions: HashSet::default(),
        variables: HashSet::default(),
        local_names: HashMap::default(),
        lone_arguments: HashSet::default(),
        possible_types: HashSet::default(),
        found: Uses::default(),
        recorder: Recorder::new(asked >= Asked::Locals),
        checker: (asked == Asked::Mistakes).then(Checker::default),
    };
    let fragments = declarations.fragments.iter();
    let code_alone = fragments.filter(|fragment| fragment.is_code);
    walker
        .bodies
        .extend(code_alone.map(|fragment| fragment.range.start));
    for declaration in &declarations.list {
        if has_code(declaration)
            && let Some(body) = &declaration.body
        {
            walker.bodies.insert(body.start);
        }
        let Some(name) = declaration.name else {
            continue;
        };
        let text = code.source.text(&name);
        match declaration.kind {
            DeclarationKind::Typedef => _ = walker.typedefs.insert(text),
            DeclarationKind::Function => _ = walker.functions.insert(text),
            DeclarationKind::Variable => _ = walker.variables.insert(text),
            _ => {}
        }
        walker.names.insert(name.start(), declaration.kind);
    }
    // `foo_t f;` can declare a function: the definition says it.
    let functions = &walker.functions;
    walker.variables.retain(|name| !functions.contains(name));
    walker.read();
    walker.found.list.sort_by_key(|used| used.name.start());
    walker.found.macro_arguments.sort();
    walker.settle_unclear();
    walker.found.locals = walker.recorder.end();
    walker.found
}

/// Declarations that have some code in common, such as the two versions of a function whose first
/// line depends on an `#if`.
pub(super) struct Region {
    range: Range<usize>,
    /// It contains the code of a function, or of a macro that defines one.
    has_code: bool,
}

fn regions(declarations: &Declarations) -> Vec<Region> {
    // They are before all the declarations.
    let fragments = declarations.fragments.iter().map(|fragment| Region {
        range: fragment.range.clone(),
        has_code: fragment.is_code,
    });
    let mut regions: Vec<Region> = fragments.collect();
    for declaration in &declarations.list {
        let range = declaration.range.clone();
        let has_code = has_code(declaration);
        match regions.last_mut() {
            Some(last) if range.start < last.range.end => {
                last.range.end = last.range.end.max(range.end);
                last.has_code |= has_code;
            }
            _ => regions.push(Region { range, has_code }),
        }
    }
    regions
}

fn has_code(declaration: &Declaration) -> bool {
    use DeclarationKind::*;
    declaration.body.is_some() && matches!(declaration.kind, Function | MacroUse)
}

pub(super) struct Walker<'s, 'a> {
    pub code: Code<'s, 'a>,
    pub flow: &'s Flow,
    regions: Vec<Region>,
    /// What is declared outside the functions, by the offset of its name.
    names: HashMap<usize, DeclarationKind>,
    /// The offset of the brace that opens the code of each function.
    bodies: HashSet<usize>,
    pub typedefs: HashSet<Cow<'a, [u8]>>,
    pub functions: HashSet<Cow<'a, [u8]>>,
    variables: HashSet<Cow<'a, [u8]>>,
    /// The number of each name that is local somewhere: they are compared all the time.
    local_names: HashMap<Cow<'a, [u8]>, NameId>,
    /// The offsets of the names that are a whole argument: a macro can expect a type there.
    lone_arguments: HashSet<usize>,
    /// The offsets of the names between parentheses that look like a macro, but can be a type.
    possible_types: HashSet<usize>,
    pub found: Uses,
    recorder: Recorder<'a>,
    /// When the mistakes are asked.
    pub checker: Option<Checker>,
}

/// What C says about a word.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Word {
    Name,
    Type,
    Tag,
    TypeOf,
    Storage,
    Qualifier,
    Attribute,
    LoneAttribute,
    AlignAs,
    Assert,
    Statement,
    SizeOf,
    /// `__func__` and what looks like it.
    Value,
}

/// Their argument is known by the compiler, not declared by the code.
const COMPILER_QUESTIONS: &[&str] = &[
    "__has_attribute",
    "__has_builtin",
    "__has_c_attribute",
    "__has_extension",
    "__has_feature",
    "__has_include",
    "__has_warning",
];

const ASSEMBLY: &[&str] = &["asm", "__asm__", "__asm", "asm_inline"];

/// An `#if` whose sides are being read.
struct OpenIf<'s> {
    sides: &'s [Side],
    /// The next side to read.
    next: usize,
    after: Place,
    before: State,
    merged: Option<State>,
}

impl<'s, 'a> Walker<'s, 'a> {
    pub fn word(&self, index: usize) -> Word {
        match self.code.mark(index) {
            Mark::Type => Word::Type,
            Mark::Tag => Word::Tag,
            Mark::TypeOf => Word::TypeOf,
            Mark::Storage => Word::Storage,
            Mark::Qualifier => Word::Qualifier,
            Mark::Attribute | Mark::AsmInline => Word::Attribute,
            Mark::LoneAttribute => Word::LoneAttribute,
            Mark::Assert => Word::Assert,
            Mark::Statement => Word::Statement,
            Mark::SizeOf | Mark::AlignOf => Word::SizeOf,
            Mark::AlignAs => Word::AlignAs,
            Mark::Value => Word::Value,
            _ => Word::Name,
        }
    }

    /// What the word declares, when it is the name of a declaration outside the functions.
    pub fn declared(&self, index: usize) -> Option<DeclarationKind> {
        self.names.get(&self.code.tokens[index].start()).copied()
    }

    pub fn local<'l>(&self, state: &'l State, name: &[u8]) -> Option<&'l Local> {
        state.local(*self.local_names.get(name)?)
    }

    /// `index` is the token of the name.
    fn declare_local(
        &mut self,
        state: &mut State,
        index: usize,
        name: Cow<'a, [u8]>,
        depth: usize,
    ) {
        let set = self.recorder.declare(self.code.tokens[index].start());
        if let Some(known) = self.declare_in(state, name, set, depth) {
            self.recorder.declare_again(known, set);
        }
    }

    fn declare_in(
        &mut self,
        state: &mut State,
        name: Cow<'a, [u8]>,
        set: SetId,
        depth: usize,
    ) -> Option<SetId> {
        let next = self.local_names.len() as NameId;
        let name = *self.local_names.entry(name).or_insert(next);
        let scope = match state.kind() {
            Kind::ForHead => state.scope(),
            _ => 0,
        };
        state.declare(name, set, depth, scope)
    }

    /// Records a use of a local name.
    fn refer(&mut self, index: usize, local: Local) {
        let start = self.code.tokens[index].start();
        self.recorder.refer(start, local.set);
    }

    fn label(&mut self, state: &State, index: usize, is_there: bool) {
        let (name, start) = (self.code.text(index), self.code.tokens[index].start());
        self.recorder.label(state.region, name, start, is_there);
    }

    pub fn region_has_code(&self, state: &State) -> bool {
        state
            .region
            .is_some_and(|region| self.regions[region].has_code)
    }

    fn read(&mut self) {
        let flow = self.flow;
        let mut open: Vec<OpenIf<'s>> = Vec::new();
        let mut state = State::new(None);
        let mut place = Place::START;
        loop {
            match flow.step(place) {
                Some(Step::Token(index)) => {
                    self.enter_region(&mut state, index);
                    if self.recorder.is_on() && self.code.is(index, CURSOR) {
                        self.recorder.cursor(self.at_cursor(&state));
                    }
                    if self.is_read(&state, index) {
                        if self.checker.is_some() {
                            self.check(&mut state, place, index);
                        }
                        self.token(&mut state, place, index);
                    }
                    place = place.after();
                }
                Some(Step::If(fork)) => {
                    open.push(OpenIf {
                        sides: &fork.sides,
                        next: 1,
                        after: place.after(),
                        before: state.clone(),
                        merged: None,
                    });
                    place = Place::start_of(fork.sides[0].block);
                }
                None => {
                    let Some(last) = open.last_mut() else {
                        return;
                    };
                    let merged = match last.merged.take() {
                        Some(merged) => merged.merge(state, &mut self.recorder),
                        None => state,
                    };
                    if let Some(side) = last.sides.get(last.next) {
                        last.next += 1;
                        last.merged = Some(merged);
                        state = last.before.clone();
                        place = Place::start_of(side.block);
                    } else {
                        state = merged;
                        place = last.after;
                        open.pop();
                    }
                }
            }
        }
    }

    /// What can be written at the next token.
    fn at_cursor(&self, state: &State) -> AtCursor {
        let is_declared = state.mode() == Mode::BeforeName
            || state.kind() == Kind::EnumValues && state.mode() == Mode::Start;
        let around = match state.tag {
            Some(Tag::Used(kind) | Tag::Defined { kind, .. }) => Around::Tag(kind),
            None if state.expected == Expected::Label => Around::Label,
            None if is_declared => Around::New,
            None => Around::Name,
        };
        let names: HashMap<NameId, &Cow<[u8]>> = self
            .local_names
            .iter()
            .map(|(name, id)| (*id, name))
            .collect();
        let mut known = HashSet::default();
        let locals = state.locals.iter().rev();
        let locals =
            locals.filter(|local| known.insert(local.name) && local.kind != LocalKind::Global);
        let locals = locals.map(|local| {
            let name = String::from_utf8_lossy(names[&local.name]);
            (name.into(), local.set, local.is_type())
        });
        // `(foo_t *)a`: a type can also start after a bracket.
        let is_after_bracket = state
            .previous
            .is_some_and(|index| self.code.mark(index) == Mark::Open(Shape::Round));
        let expected = match state.mode() {
            Mode::BeforeType => cursor::Expected::Type,
            Mode::Start
                if matches!(
                    state.kind(),
                    Kind::File | Kind::Fields | Kind::Parameters { .. }
                ) =>
            {
                cursor::Expected::Type
            }
            Mode::Expression | Mode::DeclaredValue if !is_after_bracket => cursor::Expected::Value,
            Mode::Start if state.kind() == Kind::Values => cursor::Expected::Value,
            _ => cursor::Expected::Any,
        };
        AtCursor {
            around,
            expected,
            names: locals.collect(),
        }
    }

    /// Outside the declarations, only the assertions and the assembly use something.
    fn is_read(&self, state: &State, index: usize) -> bool {
        let is_in_assertion = state.previous.is_some() && !self.is_end(state);
        state.region.is_some()
            || is_in_assertion
            || (self.code.is_word(index)
                && (self.word(index) == Word::Assert || self.code.is_in(index, ASSEMBLY)))
    }

    /// Whether the last token is the semicolon that ends the assertion.
    fn is_end(&self, state: &State) -> bool {
        state.frames.len() == 1
            && state
                .previous
                .is_some_and(|previous| self.code.mark(previous) == Mark::Semicolon)
    }

    /// Starts again from nothing in each group of declarations: a mistake in one of them doesn't
    /// change how the next ones are read.
    fn enter_region(&self, state: &mut State, index: usize) {
        let start = self.code.tokens[index].start();
        if state
            .region
            .is_some_and(|region| self.regions[region].range.contains(&start))
        {
            return;
        }
        let after = self
            .regions
            .partition_point(|region| region.range.start <= start);
        let region = after
            .checked_sub(1)
            .filter(|&region| self.regions[region].range.contains(&start));
        if region != state.region {
            *state = State::new(region);
        }
    }

    fn token(&mut self, state: &mut State, place: Place, index: usize) {
        let code = self.code;
        let after_field_access = state
            .previous
            .is_some_and(|previous| code.mark(previous) == Mark::Access);
        if let Kind::Ignored(_) = state.kind() {
            match code.bracket(index) {
                Some(Bracket::Open(Shape::Round)) if self.is_attribute_with_values(state) => {
                    state.push(Frame::new(Kind::Group { is_called: false }));
                    state.after_value = false;
                    state.tag = None;
                }
                Some(Bracket::Open(shape)) => state.push(Frame::new(Kind::Ignored(shape))),
                Some(Bracket::Close(_)) => return state.close_ignored(),
                None => {}
            }
            state.previous = Some(index);
            return;
        }
        let after_cast = std::mem::take(&mut state.after_cast);
        let last_field = state.last_field.take();
        match code.bracket(index) {
            Some(Bracket::Open(Shape::Round)) => self.open_round(state, place),
            Some(Bracket::Open(Shape::Square)) => {
                // `[[attribute]]`, and the names of the operands in assembly.
                if self.next_is(place, &["["]) && state.kind() != Kind::Assembly {
                    state.open_attribute(Shape::Square);
                    state.previous = Some(index);
                    return;
                }
                let kind = if state.kind() == Kind::Assembly {
                    Kind::Ignored(Shape::Square)
                } else {
                    Kind::Index
                };
                state.push(Frame::new(kind));
                state.after_value = false;
                state.after_declared_name = false;
            }
            Some(Bracket::Open(Shape::Curly)) => self.open_curly(state, index, after_cast),
            Some(Bracket::Close(shape)) => self.close(state, place, index, shape),
            None => match code.tokens[index].kind {
                TokenKind::Word if after_field_access => self.field(state, place, index),
                TokenKind::Word => self.any_word(state, place, index),
                TokenKind::Symbol => self.symbol(state, place, index, last_field),
                _ => {
                    if state.mode() == Mode::Start {
                        state.set_mode(Mode::Expression);
                    }
                    state.after_value = true;
                }
            },
        }
        state.previous = Some(index);
    }

    /// Whether the last token is the name of an attribute that contains values, such as
    /// `aligned(SIZE)`. In others, such as `format(printf, 1, 2)`, the names are not from the code.
    fn is_attribute_with_values(&self, state: &State) -> bool {
        state.previous.is_some_and(|previous| {
            let text = self.code.text(previous);
            let name = text.strip_prefix(b"__").unwrap_or(&text);
            let name = name.strip_suffix(b"__").unwrap_or(name);
            words::ATTRIBUTES_WITH_VALUES
                .iter()
                .any(|known| known.as_bytes() == name)
        })
    }

    fn found(&mut self, state: &State, index: usize, kind: UseKind) {
        let tokens = self.code.tokens;
        let field = state.frames[state.frames.len() - 1].field;
        self.found.list.push(Use {
            name: tokens[index],
            full_name: None,
            kind,
            field: field
                .filter(|_| matches!(kind, UseKind::Value | UseKind::ValueOrType))
                .map(|field| tokens[field]),
            is_local: false,
        });
    }

    fn open_round(&mut self, state: &mut State, place: Place) {
        if state.expected == Expected::Parentheses(Kind::Ignored(Shape::Round)) {
            state.expected = Expected::Nothing;
            return state.open_attribute(Shape::Round);
        }
        let after_declared_name = std::mem::take(&mut state.after_declared_name);
        // `(*a)();`, without a type.
        if state.kind() == Kind::File
            && state.mode() == Mode::Start
            && self.next(place).is_some_and(|next| self.is_star(next))
        {
            state.set_mode(Mode::BeforeName);
        }
        let kind = match std::mem::replace(&mut state.expected, Expected::Nothing) {
            Expected::Parentheses(kind) => kind,
            _ => match state.mode() {
                // `OF((int a))`: an old macro, that hides the parameters from old compilers.
                Mode::Start
                    if matches!(state.kind(), Kind::Parameters { .. })
                        && state
                            .previous
                            .is_some_and(|previous| self.is_open_round(previous)) =>
                {
                    state.kind()
                }
                Mode::AfterName if after_declared_name => Kind::Parameters {
                    has_code: std::mem::take(&mut state.has_code),
                },
                // `int NAME(a)(int b) { }`: a macro gives the name.
                Mode::BeforeName
                    if state
                        .previous
                        .is_some_and(|previous| self.code.is(previous, ")"))
                        && !self.next(place).is_some_and(|next| self.is_star(next)) =>
                {
                    Kind::Parameters {
                        has_code: self.region_has_code(state),
                    }
                }
                Mode::BeforeType | Mode::BeforeName => Kind::Declarator,
                _ if state.after_value => {
                    let is_generic = state
                        .previous
                        .is_some_and(|previous| self.code.is(previous, "_Generic"));
                    Kind::Arguments(if is_generic {
                        Callee::Generic
                    } else {
                        Callee::Any
                    })
                }
                _ => {
                    let inside = self.parentheses(state, place);
                    state.decided = inside.decided;
                    if let Some(name) = inside.can_be_type {
                        self.possible_types.insert(self.code.tokens[name].start());
                    }
                    inside.kind
                }
            },
        };
        if state.mode() == Mode::Start {
            state.set_mode(Mode::Expression);
        }
        let mut frame = Frame::new(kind);
        if matches!(kind, Kind::SizeOf | Kind::TypeOf) {
            frame.mode = Mode::Expression;
            if let Some(name) = self.lone_name(place) {
                let kind = if self.is_known_type(state, name) {
                    UseKind::Type
                } else {
                    UseKind::ValueOrType
                };
                state.decided = Some((name, kind));
            } else if self.parentheses(state, place).kind == Kind::Cast {
                frame.mode = Mode::BeforeType;
            }
        }
        state.push(frame);
        state.after_value = false;
    }

    fn open_curly(&mut self, state: &mut State, index: usize, after_cast: bool) {
        let tag = state.tag.take();
        let kind = if let Some(Tag::Defined { kind, .. }) = tag {
            if kind == UseKind::Enum {
                Kind::EnumValues
            } else {
                Kind::Fields
            }
        } else if self.bodies.contains(&self.code.tokens[index].start()) {
            Kind::Block
        } else if after_cast {
            Kind::Values
        } else {
            match (state.kind(), state.mode()) {
                (Kind::Values | Kind::File, _) | (_, Mode::DeclaredValue) => Kind::Values,
                _ => Kind::Block,
            }
        };
        state.expected = Expected::Nothing;
        state.push(Frame::new(kind));
        state.after_value = false;
    }

    fn close(&mut self, state: &mut State, place: Place, index: usize, shape: Shape) {
        let matching = state
            .frames
            .iter()
            .rposition(|frame| frame.kind.shape() == Some(shape));
        let is_last = matching.is_some_and(|at| at + 1 == state.frames.len());
        if !is_last {
            self.found.problems.push(Problem {
                offset: self.code.tokens[index].start(),
                kind: ProblemKind::UnexpectedClosing,
                skipped: None,
            });
        }
        let Some(at) = matching else {
            return;
        };
        let kind = state.frames[at].kind;
        if kind == (Kind::Parameters { has_code: true }) {
            // `int (*f(int a))(int b) { }`
            let before = state.frames[..at].iter().rev();
            let around = before.take_while(|frame| {
                matches!(frame.kind, Kind::Declarator | Kind::Parameters { .. })
            });
            let depth = at - around.count();
            // Those of a function inside another one disappear at its end.
            let is_inner = matches!(state.kind_at(depth - 1), Kind::Block | Kind::Arguments(_));
            let scope = if is_inner { state.scope() } else { 0 };
            for local in &mut state.locals {
                if local.depth > depth as u32 {
                    local.depth = depth as u32;
                    local.scope = scope;
                }
            }
        }
        state.close_to(at);
        state.tag = None;
        state.expected = Expected::Nothing;
        state.after_declared_name = false;
        state.after_value = true;
        match kind {
            Kind::Block => {
                // `MACRO(int f(int a) { ... })`
                let is_argument =
                    matches!(state.kind(), Kind::Arguments(_)) && state.is_in_statement();
                if is_argument || matches!(state.kind(), Kind::Block | Kind::File) {
                    state.restart();
                    self.end_statement(state, place);
                }
            }
            Kind::Fields | Kind::EnumValues => {
                if matches!(state.mode(), Mode::Start | Mode::BeforeType) {
                    state.set_mode(Mode::BeforeName);
                }
            }
            Kind::TypeOf => {
                state.set_mode(match state.mode() {
                    Mode::BeforeType => Mode::BeforeName,
                    other => other,
                });
            }
            Kind::ForHead | Kind::Condition => state.restart(),
            Kind::Cast => {
                state.after_value = false;
                state.after_cast = true;
            }
            Kind::Declarator => {
                state.set_mode(Mode::AfterName);
                state.after_declared_name = true;
            }
            Kind::Parameters { has_code: true } if state.is_old_style => {
                state.set_mode(Mode::Start)
            }
            _ => {}
        }
    }

    fn symbol(&mut self, state: &mut State, place: Place, index: usize, last_field: Option<usize>) {
        use Mode::*;
        let text = self.code.text(index);
        let was_after_name = std::mem::take(&mut state.after_declared_name);
        let (kind, mode) = (state.kind(), state.mode());
        match &*text {
            b";" => {
                state.restart();
                if kind == Kind::ForHead {
                    state.set_mode(Expression);
                } else {
                    self.end_statement(state, place);
                }
                return;
            }
            b"," => {
                match kind {
                    Kind::Parameters { .. } | Kind::Values | Kind::EnumValues => state.restart(),
                    Kind::Arguments(callee) => {
                        state.restart();
                        state.top().kind = Kind::Arguments(match callee {
                            Callee::OffsetOf { .. } => Callee::OffsetOf { is_first: false },
                            Callee::Definition { .. } => Callee::Definition { is_first: false },
                            Callee::VaArg { .. } => Callee::VaArg { is_first: false },
                            other => other,
                        });
                    }
                    _ if mode != Expression => state.set_mode(BeforeName),
                    _ => {}
                }
                state.top().field = None;
                state.after_value = false;
                return;
            }
            b"=" => {
                if matches!(mode, AfterName | BeforeName | BeforeType) {
                    state.set_mode(DeclaredValue);
                } else {
                    if mode == Start {
                        state.set_mode(Expression);
                    }
                    state.top().field = last_field;
                }
            }
            b":" if kind == Kind::Assembly => state.top().questions += 1,
            b":" => match (kind, mode) {
                (_, AfterName | BeforeName) => {
                    // The size of a field, or the type of the values of an enum.
                    state.set_mode(if state.tag.is_some() {
                        BeforeType
                    } else {
                        DeclaredValue
                    });
                }
                _ if state.top().questions > 0 => state.top().questions -= 1,
                (Kind::Block, _) => state.restart(),
                _ => {}
            },
            b"?" => state.top().questions += 1,
            // `*a;`, without a type, is an `int` in old code.
            b"*" | b"^"
                if matches!(mode, BeforeType | BeforeName)
                    || (mode == Start && kind == Kind::File) =>
            {
                state.set_mode(BeforeName);
                return;
            }
            b"++" | b"--" => {
                if mode == Start {
                    state.set_mode(Expression);
                }
                return;
            }
            b"..." if was_after_name => {}
            // `int *a &b;`, the way to write `int *a = &b;` before 1978.
            b"&" | b"-" if kind == Kind::File && mode == AfterName => {
                state.set_mode(DeclaredValue);
            }
            _ => {
                if mode == Start {
                    state.set_mode(Expression);
                }
                // `&&label`
                if *text == *b"&&" && !state.after_value {
                    state.expected = Expected::Label;
                } else if state.expected == Expected::Label {
                    // `goto *a;`
                    state.expected = Expected::Nothing;
                }
            }
        }
        state.after_value = false;
    }

    /// A name after `.` or `->`.
    fn field(&mut self, state: &mut State, place: Place, index: usize) {
        if self.is_called_later(state, place) {
            self.found(state, index, UseKind::FieldCall);
        }
        state.last_field = Some(index);
        state.after_value = true;
    }

    fn any_word(&mut self, state: &mut State, place: Place, index: usize) {
        use Mode::*;
        let is_start = matches!(state.mode(), Start | BeforeType);
        match self.word(index) {
            Word::Name => self.name(state, place, index),
            Word::Attribute => {
                let is_assembly = self.code.is_in(index, ASSEMBLY);
                state.expected = Expected::Parentheses(if is_assembly {
                    Kind::Assembly
                } else {
                    Kind::Ignored(Shape::Round)
                });
            }
            Word::LoneAttribute => {}
            // `_Atomic(int) a`
            Word::Qualifier if self.code.is(index, "_Atomic") && self.next_is(place, &["("]) => {
                if is_start {
                    state.set_mode(BeforeType);
                }
                state.expected = Expected::Parentheses(Kind::TypeOf);
            }
            Word::Storage | Word::Qualifier => {
                // After a macro without a semicolon.
                if matches!(state.kind(), Kind::File | Kind::Block)
                    && state.mode() == Expression
                    && self.word(index) == Word::Storage
                    && state
                        .previous
                        .is_some_and(|previous| self.code.is(previous, ")"))
                {
                    state.restart();
                }
                if state.expected == Expected::Nothing && state.mode() == Start {
                    state.set_mode(BeforeType);
                }
                state.top().is_extern |= self.code.is(index, "extern");
                state.top().is_typedef |= self.code.is(index, "typedef");
            }
            Word::Type => {
                if is_start {
                    state.set_mode(BeforeName);
                }
            }
            Word::TypeOf => {
                if is_start {
                    state.set_mode(BeforeType);
                }
                state.expected = Expected::Parentheses(Kind::TypeOf);
            }
            Word::Tag => {
                let kind = match &*self.code.text(index) {
                    b"struct" => UseKind::Struct,
                    b"union" => UseKind::Union,
                    _ => UseKind::Enum,
                };
                state.tag = Some(match self.definition(place) {
                    Some(name) => Tag::Defined { kind, name },
                    None => Tag::Used(kind),
                });
                if is_start {
                    state.set_mode(BeforeName);
                }
            }
            Word::Assert => state.expected = Expected::Parentheses(Kind::Condition),
            Word::SizeOf => {
                state.expected = Expected::Parentheses(Kind::SizeOf);
                if state.mode() == Start {
                    state.set_mode(Expression);
                }
                state.after_value = false;
            }
            // `alignas(foo_t) char a[8];`
            Word::AlignAs => {
                if state.mode() == Start {
                    state.set_mode(BeforeType);
                }
                state.expected = Expected::Parentheses(Kind::SizeOf);
            }
            // `__label__ a, b;`
            Word::Value if self.code.is(index, "__label__") => {
                state.set_mode(Expression);
                state.expected = Expected::Labels;
            }
            Word::Value => {
                if state.mode() == Start {
                    state.set_mode(Expression);
                }
                state.after_value = true;
            }
            Word::Statement => self.statement(state, place, index),
        }
    }

    fn statement(&mut self, state: &mut State, place: Place, index: usize) {
        let text = self.code.text(index);
        // `asm goto (...)`
        if state.expected == Expected::Parentheses(Kind::Assembly) {
            return;
        }
        if self.checker.is_some() {
            self.start_header(state, &text);
        }
        state.restart();
        state.set_mode(Mode::Expression);
        match &*text {
            b"else" => state.set_mode(Mode::Start),
            b"do" => {
                state.set_mode(Mode::Start);
                state.start_in_scope(UnfinishedKind::Do);
            }
            // They are there until the end of the statement, with its `else`.
            b"if" | b"switch" if self.declares_in_condition(place) => {
                state.expected = Expected::Parentheses(Kind::ForHead);
                state.start_scope();
                if self.code.is(index, "if") {
                    state.start_in_scope(UnfinishedKind::If);
                }
            }
            b"if" => {
                state.expected = Expected::Parentheses(Kind::Condition);
                state.start_in_scope(UnfinishedKind::If);
            }
            b"while" | b"switch" => {
                state.expected = Expected::Parentheses(Kind::Condition);
            }
            b"for" => {
                state.expected = Expected::Parentheses(Kind::ForHead);
                state.start_scope();
            }
            b"goto" => state.expected = Expected::Label,
            // `break outer;`
            b"break" | b"continue" if self.next(place).is_some_and(|next| self.is_label(next)) => {
                state.expected = Expected::Label;
            }
            _ => {}
        }
    }

    fn is_label(&self, index: usize) -> bool {
        let next = self
            .code
            .significant(index + 1..self.code.tokens.len())
            .next();
        self.code.is_word(index)
            && self.word(index) == Word::Name
            && next.is_some_and(|next| self.code.is(next, ";"))
    }

    /// `if (int a = f(); a > 1)`, or `if (int a = f())`, of the next version of C. `place` is the one of the `if`.
    fn declares_in_condition(&self, place: Place) -> bool {
        /// A longer condition has no declaration.
        const FAR: usize = 300;
        let mut depth = 0;
        // Before the first `=`: only a type and a name.
        let mut before = Vec::new();
        let mut is_before = true;
        for index in self.flow.first_path(place.after()).take(FAR) {
            match self.code.bracket(index) {
                Some(Bracket::Open(_)) => depth += 1,
                Some(Bracket::Close(_)) if depth == 1 => return false,
                Some(Bracket::Close(_)) => depth -= 1,
                None if depth == 0 => return false,
                None => {}
            }
            if depth == 1 && self.code.mark(index) == Mark::Semicolon {
                return true;
            }
            if depth == 1 && is_before && self.code.is(index, "=") {
                is_before = false;
                if let [_, first, .., last] = before[..]
                    && self.code.is_word(first)
                    && self.code.is_word(last)
                    && before[1..]
                        .iter()
                        .all(|&index| self.code.is_word(index) || self.code.is(index, "*"))
                {
                    return true;
                }
            }
            if is_before {
                before.push(index);
            }
        }
        false
    }

    fn end_statement(&self, state: &mut State, place: Place) {
        state.after_statement = self.checker.is_some();
        if state.is_in_statement() {
            let next_is = |word| self.next_is(place, &[word]);
            state.end_statement(next_is("else"), next_is("while"));
        }
    }

    fn name(&mut self, state: &mut State, place: Place, index: usize) {
        use Mode::*;
        if matches!(state.expected, Expected::Label | Expected::Labels) {
            if state.expected == Expected::Label {
                state.expected = Expected::Nothing;
            }
            state.after_value = true;
            self.label(state, index, false);
            return;
        }
        // `enum a : foo_t;` is read as `enum a : foo_t {`. In a struct, it is the size of a field.
        if matches!(state.tag, Some(Tag::Used(UseKind::Enum)))
            && matches!(state.kind(), Kind::File | Kind::Block)
            && self.next_is(place, &[":"])
        {
            state.tag = Some(Tag::Defined {
                kind: UseKind::Enum,
                name: Some(index),
            });
        }
        if let Some(tag) = state.tag {
            match tag {
                // `struct a;`
                Tag::Used(_) if self.declared(index).is_some() => state.tag = None,
                Tag::Used(kind) => {
                    state.tag = None;
                    // A type of the function.
                    if let Some(&local) = self.local(state, &self.tag_name(kind, index)) {
                        return self.refer(index, local);
                    }
                    if self.next_is(place, &["("]) && self.code.is_upper(index) {
                        self.macro_name(state, place, index);
                    } else {
                        self.found(state, index, kind);
                    }
                }
                Tag::Defined { kind, name } if name == Some(index) => {
                    if let Some(block) = state.block() {
                        let name = self.tag_name(kind, index).into();
                        self.declare_local(state, index, name, block);
                    }
                }
                // `enum a : foo_t {`
                Tag::Defined { .. } if state.mode() == BeforeType => {
                    self.found(state, index, UseKind::Type);
                }
                Tag::Defined { .. } => self.macro_name(state, place, index),
            }
            return;
        }
        // `TYPE(foo_t) a;`
        let is_after_type = matches!(state.kind(), Kind::Block | Kind::Fields)
            && matches!(state.mode(), Expression | BeforeType)
            && state
                .previous
                .is_some_and(|previous| self.is_whole_call(previous))
            && !self.code.is_reserved(index)
            && self.next_is(place, &[";"])
            && self.local(state, &self.code.text(index)).is_none();
        if is_after_type {
            state.set_mode(BeforeName);
        }
        // A macro that is a whole statement has no semicolon.
        let is_new_statement =
            state.kind() == Kind::Block && state.mode() == Expression && state.after_value;
        if is_new_statement
            && state
                .previous
                .is_some_and(|previous| self.code.is(previous, ")") || self.code.is_word(previous))
        {
            state.restart();
        }
        // `NAMES(a) b,`: there can be no comma after a macro.
        let is_enum_value = state.mode() == Start
            || self.declared(index) == Some(DeclarationKind::EnumValue)
            || state
                .previous
                .is_some_and(|previous| self.code.is(previous, ")"));
        if state.kind() == Kind::EnumValues && state.mode() != DeclaredValue && is_enum_value {
            return self.enum_value(state, place, index);
        }
        if state.mode() == Start {
            self.start(state, place, index);
            if state.mode() == Start {
                return;
            }
        }
        match state.mode() {
            Expression | DeclaredValue | Start => self.value(state, place, index),
            BeforeType => self.before_type(state, place, index),
            BeforeName => self.before_name(state, place, index),
            AfterName => self.macro_name(state, place, index),
        }
    }

    /// `struct a` and `a` are two different names.
    fn tag_name(&self, kind: UseKind, index: usize) -> Vec<u8> {
        let tag: &[u8] = match kind {
            UseKind::Struct => b"struct ",
            UseKind::Union => b"union ",
            _ => b"enum ",
        };
        [tag, &self.code.text(index)].concat()
    }

    /// Decides what starts with this name. It stays at the start when nothing is left to do.
    fn start(&mut self, state: &mut State, place: Place, index: usize) {
        use Mode::*;
        let is_alone = self.next_is(place, &[",", ")"]);
        let is_before_colon = self.next_is(place, &[":"]);
        let mode = match state.kind() {
            Kind::File | Kind::Fields => BeforeType,
            // A label.
            Kind::Block if is_before_colon => return self.label(state, index, true),
            Kind::Block | Kind::ForHead => {
                if self.starts_declaration(state, place, index) {
                    let name = self.local_names.get(&self.code.text(index)).copied();
                    state
                        .locals
                        .retain(|local| local.is_type() || Some(local.name) != name);
                    BeforeType
                } else {
                    Expression
                }
            }
            // `field: value`, the old way to write `.field = value`.
            Kind::Values if is_before_colon => {
                state.top().field = Some(index);
                return;
            }
            // `void f(foo_t) { }` is allowed since C23.
            Kind::Parameters { has_code: true }
                if is_alone
                    && (!self.is_known_type(state, index) || self.has_old_arguments(place)) =>
            {
                let start = self.code.tokens[index].start();
                self.recorder.declare_without_type(start);
                self.declare_local(state, index, self.code.text(index), state.frames.len());
                state.is_old_style = true;
                return;
            }
            Kind::Parameters { .. } => BeforeType,
            Kind::Arguments(callee) => {
                let is_type = match callee {
                    // `DEFINE(name, foo_t, a)`
                    Callee::Definition { is_first } if is_alone => {
                        if is_first || self.is_known_type(state, index) {
                            return;
                        }
                        self.declare_local(state, index, self.code.text(index), 1);
                        return;
                    }
                    Callee::OffsetOf { is_first: false } => return,
                    Callee::OffsetOf { .. } | Callee::VaArg { is_first: false } => true,
                    _ => self.starts_argument(state, place, index),
                };
                if is_type { BeforeType } else { Expression }
            }
            _ => Expression,
        };
        state.set_mode(mode);
    }

    /// The name of a value of an enum.
    fn enum_value(&mut self, state: &mut State, place: Place, index: usize) {
        if self.next_is(place, &["("]) {
            self.macro_name(state, place, index);
        } else if let Some(block) = state.block() {
            self.declare_local(state, index, self.code.text(index), block);
        } else if self.declared(index).is_none() {
            self.macro_name(state, place, index);
        }
        state.set_mode(Mode::AfterName);
    }

    fn before_type(&mut self, state: &mut State, place: Place, index: usize) {
        match self.declared(index) {
            Some(DeclarationKind::MacroUse) => {
                state.set_mode(Mode::Expression);
                return self.value(state, place, index);
            }
            Some(_) => return self.before_name(state, place, index),
            None => {}
        }
        // `struct a { NAME(b) }`, when `NAME` has a definition for each place: some of them give
        // statements, such as `b->c = d;`.
        const AFTER_VALUE: [&str; 12] = [
            "->", ".", "=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "[",
        ];
        if state.kind() == Kind::Fields && self.next_is(place, &AFTER_VALUE) {
            state.set_mode(Mode::Expression);
            return self.value(state, place, index);
        }
        // `auto a = b;`, and `register a;`, which is an `int`.
        let is_after_storage = || {
            let previous = state.previous.filter(|&word| self.code.is_word(word));
            previous.is_some_and(|word| self.word(word) == Word::Storage)
                && self.next_is(place, &[";", ",", "["])
        };
        if matches!(state.kind(), Kind::Block | Kind::ForHead)
            && (self.next_is(place, &["="]) || is_after_storage())
        {
            return self.before_name(state, place, index);
        }
        // `foo_t (*a)(int)`, `foo_t (f)(int)`
        let is_type = if self
            .next(place)
            .is_some_and(|next| self.is_open_round(next))
        {
            self.is_declarator(state, place)
        } else {
            self.is_type(state, place, index)
        };
        if !is_type {
            return self.macro_name(state, place, index);
        }
        match self.local(state, &self.code.text(index)) {
            Some(&local) => self.refer(index, local),
            None => self.found(state, index, UseKind::Type),
        }
        state.set_mode(Mode::BeforeName);
    }

    fn before_name(&mut self, state: &mut State, place: Place, index: usize) {
        let declared = self.declared(index);
        if declared.is_none() {
            let around = state
                .frames
                .iter()
                .rposition(|frame| frame.kind != Kind::Declarator)
                .unwrap_or(0);
            let depth = match state.frames[around].kind {
                Kind::Cast | Kind::SizeOf | Kind::TypeOf => None,
                Kind::File if !state.is_old_style => None,
                Kind::ForHead => Some(around),
                Kind::Arguments(Callee::Definition { .. }) => Some(1),
                // `TRACE_EVENT(name, ARGS(int a), ASSIGN(b = a;))`: the macro makes functions with
                // these arguments, for all that it contains.
                Kind::Arguments(Callee::Any)
                    if state.is_in_macro_call(around) && self.next_is(place, &[",", ")"]) =>
                {
                    Some(2)
                }
                _ => Some(around + 1),
            };
            // `foo_t *RESTRICT,` in the arguments of a function that is only declared.
            let is_macro = state.kind() == Kind::Parameters { has_code: false }
                && self.code.is_upper(index)
                // `foo_t *L1,` is a name.
                && self.code.text(index).len() > 3
                && self.next_is(place, &[",", ")"])
                && state.previous.is_some_and(|star| self.is_star(star));
            let is_name = !is_macro && self.is_declared_name(state, place, index);
            // `struct { ... } __packed;`
            let is_attribute = self.code.is_reserved(index)
                && self
                    .next(place)
                    .is_some_and(|next| self.code.is(next, ";") || self.code.is_word(next))
                && state
                    .previous
                    .is_some_and(|previous| self.code.is(previous, "}"))
                // A variable of the function: `struct { ... } __a; __a.b = 1;`
                && !(state.kind() == Kind::Block && self.is_used_later(place, index));
            // A field is never a function: `foo_t X(a);`
            let is_call = state.kind() == Kind::Fields && self.next_is(place, &["("]);
            let is_name = is_name && !is_attribute && !is_call;
            let Some(depth) = depth.filter(|_| is_name) else {
                return self.macro_name(state, place, index);
            };
            // `extern int a;` and `int f(void);` inside a function name something global.
            let is_function = match state.kind() {
                Kind::Parameters { .. } => false,
                // `int (*f(void))[3];`
                Kind::Declarator => state.frames[around].kind == Kind::Block,
                _ => true,
            } && self.next_is(place, &["("]);
            let can_be_inner = matches!(state.kind(), Kind::Block | Kind::Arguments(_));
            if is_function && can_be_inner && self.has_inner_code(place) {
                self.declare_local(state, index, self.code.text(index), depth);
                // It is not the last one when another `#if` has the same function.
                let name = self.local_names.get(&self.code.text(index)).copied();
                let mut locals = state.locals.iter_mut().rev();
                if let Some(function) = locals.find(|local| Some(local.name) == name) {
                    function.kind = LocalKind::Function;
                }
                state.start_scope();
                state.set_mode(Mode::AfterName);
                state.has_code = true;
                state.after_declared_name = true;
                state.after_value = true;
                return;
            }
            if state.frames[around].kind != Kind::Fields {
                let is_global = state.frames[around].is_extern || is_function;
                let name = self.code.text(index);
                if !is_global {
                    self.declare_local(state, index, name, depth);
                } else {
                    let start = self.code.tokens[index].start();
                    self.recorder.declare_global(start);
                    if self.local(state, &name).is_some() {
                        self.declare_in(state, name, 0, depth);
                        if let Some(last) = state.locals.last_mut() {
                            last.kind = LocalKind::Global;
                        }
                    }
                }
            }
        }
        state.has_code = declared == Some(DeclarationKind::Function) && self.region_has_code(state);
        state.set_mode(Mode::AfterName);
        state.after_declared_name = true;
        state.after_value = true;
    }

    /// A word that C doesn't expect here.
    fn macro_name(&mut self, state: &mut State, place: Place, index: usize) {
        // `int __attribute (*a)(void);`
        let is_attribute = state.mode() == Mode::BeforeName
            && self.code.is_reserved(index)
            && self.is_declarator(state, place);
        if self.next_is(place, &["("]) && !is_attribute {
            self.found(state, index, UseKind::Call);
            // `int f OF((int a));`, when nothing says what this macro is.
            let declared = state.previous.and_then(|name| self.declared(name));
            let has_parameters = state.after_declared_name
                && state.kind() == Kind::File
                && declared == Some(DeclarationKind::Function)
                && self
                    .after(place)
                    .take(2)
                    .filter(|&next| self.is_open_round(next))
                    .count()
                    == 2;
            state.expected = Expected::Parentheses(if has_parameters {
                Kind::Parameters {
                    has_code: std::mem::take(&mut state.has_code),
                }
            } else {
                Kind::Arguments(Callee::Any)
            });
        } else {
            self.found(state, index, UseKind::Macro);
        }
        state.after_declared_name = false;
    }

    /// A name in an expression.
    fn value(&mut self, state: &mut State, place: Place, index: usize) {
        state.after_value = true;
        let decided = state.decided.take_if(|(name, _)| *name == index);
        let text = self.code.text(index);
        let is_called = self.next_is(place, &["("]);
        if let Some(&local) = self.local(state, &text) {
            self.refer(index, local);
            if local.kind == LocalKind::Variable
                && (is_called || self.is_called_later(state, place))
            {
                self.found(state, index, UseKind::PointerCall);
                self.found.list.last_mut().expect("just added").is_local = true;
            }
            if state.is_macro_argument(&local) {
                let start = self.code.tokens[index].start();
                self.found.macro_arguments.push(start);
            }
            return;
        }
        // The labels of `asm goto`.
        if state.kind() == Kind::Assembly && state.top().questions > 3 {
            return self.label(state, index, false);
        }
        let kind = if let Some((_, kind)) = decided {
            kind
        } else if is_called {
            let callee = match &*text {
                b"offsetof" | b"__builtin_offsetof" => Callee::OffsetOf { is_first: true },
                b"va_arg" | b"__builtin_va_arg" => Callee::VaArg { is_first: true },
                _ if self.declared(index).is_some() && self.region_has_code(state) => {
                    Callee::Definition { is_first: true }
                }
                _ => Callee::Any,
            };
            // `__has_attribute(a)`: the name is not from the code.
            state.expected = Expected::Parentheses(if self.code.is_in(index, COMPILER_QUESTIONS) {
                Kind::Ignored(Shape::Round)
            } else {
                Kind::Arguments(callee)
            });
            if self.variables.contains(&*text) {
                UseKind::PointerCall
            } else {
                UseKind::Call
            }
        } else if self.is_called_later(state, place) {
            // `(f)(a)` is a normal call.
            let is_alone = state
                .previous
                .is_some_and(|previous| self.is_open_round(previous))
                && self.next_is(place, &[")"]);
            if is_alone {
                UseKind::Call
            } else {
                UseKind::PointerCall
            }
        } else if state.kind() == Kind::Arguments(Callee::Generic)
            && state.top().questions == 0
            && self.next_is(place, &[":"])
        {
            // `_Generic(a, foo_t: 1)`
            UseKind::Type
        } else {
            let is_first = state
                .previous
                .is_some_and(|previous| self.code.is_in(previous, &["(", ","]));
            if is_first
                && matches!(state.kind(), Kind::Arguments(_))
                && self.next_is(place, &[",", ")"])
            {
                self.lone_arguments.insert(self.code.tokens[index].start());
                if text.ends_with(b"_t") || self.is_after_unclear_type(state) {
                    self.found(state, index, UseKind::ValueOrType);
                    return;
                }
            }
            UseKind::Value
        };
        self.found(state, index, kind);
    }

    /// Whether a closing parenthesis ends `NAME(...)`, with nothing before it in the statement.
    fn is_whole_call(&self, close: usize) -> bool {
        if !self.code.is(close, ")") {
            return false;
        }
        let is_significant = |index: &usize| self.code.tokens[*index].kind.is_significant();
        let mut depth = 0;
        let mut before = (0..=close)
            .rev()
            .filter(is_significant)
            .skip_while(|&index| {
                match self.code.bracket(index) {
                    Some(Bracket::Close(_)) => depth += 1,
                    Some(Bracket::Open(_)) => depth -= 1,
                    None => {}
                }
                depth > 0
            });
        // The opening parenthesis.
        before.next();
        before
            .next()
            .is_some_and(|name| self.code.is_word(name) && self.word(name) == Word::Name)
            && before
                .next()
                .is_none_or(|index| self.code.is_in(index, &[";", "{", "}", ":"]))
    }

    /// For `b` in `(a)(b)`: these can be two types, before a value.
    fn is_after_unclear_type(&self, state: &State) -> bool {
        let is_significant = |index: &usize| self.code.tokens[*index].kind.is_significant();
        state.previous.is_some_and(|open| {
            let before = (0..open).rev().find(is_significant);
            self.is_open_round(open) && before.is_some_and(|before| self.code.is(before, ")"))
        })
    }

    /// In `static u64 notrace f(void)`, nothing says which word is the type and which one is a
    /// macro: the other uses of the same names decide.
    fn settle_macros(&mut self) {
        let source = self.code.source;
        let list = &mut self.found.list;
        let is_unsure = |first: &Use, second: &Use| {
            let are_type_and_macro = matches!(
                (first.kind, second.kind),
                (UseKind::Macro, UseKind::Type) | (UseKind::Type, UseKind::Macro)
            );
            let between = source.bytes().get(first.name.end()..second.name.start());
            are_type_and_macro
                && between.is_some_and(|between| {
                    let mut words = between.split(u8::is_ascii_whitespace);
                    words.all(|word| word.is_empty() || word == b"const")
                })
        };
        let unsure: Vec<usize> = (1..list.len())
            .filter(|&at| is_unsure(&list[at - 1], &list[at]))
            .collect();
        if unsure.is_empty() {
            return;
        }
        let mut votes: HashMap<_, isize> = HashMap::default();
        let mut pairs = unsure.iter().copied().peekable();
        for (at, used) in list.iter().enumerate() {
            while pairs.next_if(|&pair| pair < at).is_some() {}
            // The pairs themselves say nothing.
            let is_in_pair = pairs
                .peek()
                .is_some_and(|&pair| pair == at || pair == at + 1);
            let vote = match used.kind {
                UseKind::Type => 1,
                UseKind::Macro => -1,
                _ => continue,
            };
            if !is_in_pair {
                *votes.entry(source.text(&used.name)).or_default() += vote;
            }
        }
        for at in unsure {
            let vote = |used: &Use| votes.get(&source.text(&used.name)).copied().unwrap_or(0);
            let (first, second) = (vote(&list[at - 1]), vote(&list[at]));
            let is_wrong = match list[at].kind {
                UseKind::Type => first > second,
                _ => second > first,
            };
            // A swap can change the next pair.
            if is_wrong && is_unsure(&list[at - 1], &list[at]) {
                let kind = list[at].kind;
                list[at].kind = std::mem::replace(&mut list[at - 1].kind, kind);
            }
        }
    }

    /// In a file, the same name can't be a type here and a value there: what is clear at one
    /// place says what it is elsewhere.
    fn settle_unclear(&mut self) {
        let source = self.code.source;
        self.settle_macros();
        let mut types = HashSet::default();
        let mut values = HashSet::default();
        for used in &self.found.list {
            match used.kind {
                UseKind::Type => _ = types.insert(source.text(&used.name)),
                UseKind::Value if self.lone_arguments.contains(&used.name.start()) => {}
                UseKind::Value | UseKind::Call => _ = values.insert(source.text(&used.name)),
                _ => {}
            }
        }
        for used in &mut self.found.list {
            let is_unclear = used.kind == UseKind::ValueOrType;
            let can_be_type = self.possible_types.contains(&used.name.start());
            if !is_unclear && !can_be_type && used.kind != UseKind::Value {
                continue;
            }
            let name = source.text(&used.name);
            if types.contains(&name) {
                used.kind = UseKind::Type;
                used.field = None;
            } else if is_unclear
                && (values.contains(&name)
                    || self.functions.contains(&*name)
                    || self.variables.contains(&*name))
            {
                used.kind = UseKind::Value;
            }
        }
    }
}
