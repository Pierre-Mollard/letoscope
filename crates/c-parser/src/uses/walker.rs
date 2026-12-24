//! Reads the code in order, with both sides of each `#if`, and records the names it uses.
//!
//! Each token is read once. At an `#if`, every side starts from the same state, then the reading
//! continues with the state of the first one.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::LazyLock;

use super::state::*;
use super::{Use, UseKind, Uses};
use crate::code::{Bracket, Code, Shape};
use crate::declaration::flow::{Flow, Place, Side, Step};
use crate::declaration::words;
use crate::declaration::{Declaration, DeclarationKind, Declarations};
use crate::directive::Directives;
use crate::problem::{Problem, ProblemKind};
use crate::token::TokenKind;

pub(super) fn read(code: Code, directives: &Directives, declarations: &Declarations) -> Uses {
    let flow = Flow::new(code, directives);
    let mut walker = Walker {
        code,
        flow: &flow,
        regions: regions(declarations),
        names: HashMap::new(),
        bodies: HashSet::new(),
        typedefs: HashSet::new(),
        functions: HashSet::new(),
        variables: HashSet::new(),
        lone_arguments: HashSet::new(),
        possible_types: HashSet::new(),
        found: Uses::default(),
    };
    for declaration in &declarations.list {
        if has_code(declaration)
            && let Some(body) = &declaration.body
        {
            walker.bodies.insert(body.start);
        }
        let Some(name) = declaration.name else {
            continue;
        };
        let text = code.source.text(&name).into_owned();
        match declaration.kind {
            DeclarationKind::Typedef => _ = walker.typedefs.insert(text),
            DeclarationKind::Function => _ = walker.functions.insert(text),
            DeclarationKind::Variable => _ = walker.variables.insert(text),
            _ => {}
        }
        walker.names.insert(name.start, declaration.kind);
    }
    // `foo_t f;` can declare a function: the definition says it.
    let functions = &walker.functions;
    walker.variables.retain(|name| !functions.contains(name));
    walker.read();
    walker.found.list.sort_by_key(|used| used.name.start);
    walker.settle_unclear();
    walker.found
}

/// Declarations that have some code in common, such as the two versions of a function whose first
/// line depends on an `#if`.
struct Region {
    range: Range<usize>,
    /// It contains the code of a function, or of a macro that defines one.
    has_code: bool,
}

fn regions(declarations: &Declarations) -> Vec<Region> {
    let mut regions: Vec<Region> = Vec::new();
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
    pub typedefs: HashSet<Vec<u8>>,
    pub functions: HashSet<Vec<u8>>,
    variables: HashSet<Vec<u8>>,
    /// The offsets of the names that are a whole argument: a macro can expect a type there.
    lone_arguments: HashSet<usize>,
    /// The offsets of the names between parentheses that look like a macro, but can be a type.
    possible_types: HashSet<usize>,
    found: Uses,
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

static WORDS: LazyLock<HashMap<&[u8], Word>> = LazyLock::new(|| {
    let size_of = &[
        "sizeof",
        "_Alignof",
        "alignof",
        "__alignof__",
        "__alignof",
        "_Alignas",
        "alignas",
    ];
    let values = &[
        "__func__",
        "__FUNCTION__",
        "__PRETTY_FUNCTION__",
        "__VA_ARGS__",
        "_Generic",
        "__label__",
    ];
    let lists: [(&[&'static str], Word); 12] = [
        (words::TYPES, Word::Type),
        (words::TAGGED, Word::Tag),
        (words::TYPEOF, Word::TypeOf),
        (words::STORAGE, Word::Storage),
        (words::QUALIFIERS, Word::Qualifier),
        (words::ATTRIBUTES, Word::Attribute),
        (words::LONE_ATTRIBUTES, Word::LoneAttribute),
        (words::ASSERTS, Word::Assert),
        (words::STATEMENTS, Word::Statement),
        (size_of, Word::SizeOf),
        (values, Word::Value),
        // Linux defines it, for `asm __inline`.
        (&["asm_inline"], Word::Attribute),
    ];
    let pairs = lists
        .into_iter()
        .flat_map(|(list, word)| list.iter().map(move |text| (text.as_bytes(), word)));
    pairs.collect()
});

/// An `#if` whose sides are being read.
struct OpenIf<'s, 'a> {
    sides: &'s [Side],
    /// The next side to read.
    next: usize,
    after: Place,
    before: State<'a>,
    merged: Option<State<'a>>,
}

impl<'s, 'a> Walker<'s, 'a> {
    pub fn word(&self, index: usize) -> Word {
        let text = self.code.text(index);
        WORDS.get(&*text).copied().unwrap_or(Word::Name)
    }

    /// What the word declares, when it is the name of a declaration outside the functions.
    pub fn declared(&self, index: usize) -> Option<DeclarationKind> {
        self.names.get(&self.code.tokens[index].start).copied()
    }

    fn region_has_code(&self, state: &State) -> bool {
        state
            .region
            .is_some_and(|region| self.regions[region].has_code)
    }

    fn read(&mut self) {
        let flow = self.flow;
        let mut open: Vec<OpenIf<'s, 'a>> = Vec::new();
        let mut state = State::new(None);
        let mut place = Place::START;
        loop {
            match flow.step(place) {
                Some(Step::Token(index)) => {
                    self.enter_region(&mut state, *index);
                    if self.is_read(&state, *index) {
                        self.token(&mut state, place, *index);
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
                        Some(merged) => merged.merge(state),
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
                .is_some_and(|previous| self.code.is(previous, ";"))
    }

    /// Starts again from nothing in each group of declarations: a mistake in one of them doesn't
    /// change how the next ones are read.
    fn enter_region(&self, state: &mut State<'a>, index: usize) {
        let start = self.code.tokens[index].start;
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

    fn token(&mut self, state: &mut State<'a>, place: Place, index: usize) {
        let code = self.code;
        let after_field_access = state
            .previous
            .is_some_and(|previous| code.is_in(previous, &[".", "->"]));
        if let Kind::Ignored(_) = state.kind() {
            match code.bracket(index) {
                Some(Bracket::Open(Shape::Round)) if self.is_attribute_with_values(state) => {
                    state
                        .frames
                        .push(Frame::new(Kind::Group { is_called: false }));
                    state.after_value = false;
                    state.tag = None;
                }
                Some(Bracket::Open(shape)) => state.frames.push(Frame::new(Kind::Ignored(shape))),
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
                let is_ignored = state.kind() == Kind::Assembly
                    || (!state.after_value && self.next_is(place, &["["]));
                let kind = if is_ignored {
                    Kind::Ignored(Shape::Square)
                } else {
                    Kind::Index
                };
                state.frames.push(Frame::new(kind));
                state.after_value = false;
                state.after_declared_name = false;
            }
            Some(Bracket::Open(Shape::Curly)) => self.open_curly(state, index, after_cast),
            Some(Bracket::Close(shape)) => self.close(state, index, shape),
            None => match code.tokens[index].kind {
                TokenKind::Word if after_field_access => self.field(state, place, index),
                TokenKind::Word => self.any_word(state, place, index),
                TokenKind::Symbol => self.symbol(state, index, last_field),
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

    fn open_round(&mut self, state: &mut State<'a>, place: Place) {
        if state.expected == Expected::Parentheses(Kind::Ignored(Shape::Round)) {
            state.expected = Expected::Nothing;
            return state.open_attribute();
        }
        let after_declared_name = std::mem::take(&mut state.after_declared_name);
        let kind = match std::mem::replace(&mut state.expected, Expected::Nothing) {
            Expected::Parentheses(kind) => kind,
            _ => match state.mode() {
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
                        self.possible_types.insert(self.code.tokens[name].start);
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
        state.frames.push(frame);
        state.after_value = false;
    }

    fn open_curly(&mut self, state: &mut State<'a>, index: usize, after_cast: bool) {
        let tag = state.tag.take();
        let kind = if let Some(Tag::Defined { kind, .. }) = tag {
            if kind == UseKind::Enum {
                Kind::EnumValues
            } else {
                Kind::Fields
            }
        } else if self.bodies.contains(&self.code.tokens[index].start) {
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
        state.frames.push(Frame::new(kind));
        state.after_value = false;
    }

    fn close(&mut self, state: &mut State<'a>, index: usize, shape: Shape) {
        let matching = state
            .frames
            .iter()
            .rposition(|frame| frame.kind.shape() == Some(shape));
        let is_last = matching.is_some_and(|at| at + 1 == state.frames.len());
        if !is_last {
            self.found.problems.push(Problem {
                offset: self.code.tokens[index].start,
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
            let around = before.take_while(|frame| frame.kind == Kind::Declarator);
            let depth = at - around.count();
            for local in &mut state.locals {
                local.depth = local.depth.min(depth);
            }
        }
        state.close_to(at);
        state.tag = None;
        state.expected = Expected::Nothing;
        state.after_declared_name = false;
        state.after_value = true;
        match kind {
            Kind::Block => {
                if matches!(state.kind(), Kind::Block | Kind::File) {
                    state.restart();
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

    fn symbol(&mut self, state: &mut State<'a>, index: usize, last_field: Option<usize>) {
        use Mode::*;
        let text = self.code.text(index);
        let was_after_name = std::mem::take(&mut state.after_declared_name);
        let (kind, mode) = (state.kind(), state.mode());
        match &*text {
            b";" => {
                state.restart();
                if kind == Kind::ForHead {
                    state.set_mode(Expression);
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
            b"*" | b"^" if matches!(mode, BeforeType | BeforeName) => {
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
            _ => {
                if mode == Start {
                    state.set_mode(Expression);
                }
                // `&&label`
                if *text == *b"&&" && !state.after_value {
                    state.expected = Expected::Label;
                }
            }
        }
        state.after_value = false;
    }

    /// A name after `.` or `->`.
    fn field(&mut self, state: &mut State<'a>, place: Place, index: usize) {
        if self.is_called_later(state, place) {
            self.found(state, index, UseKind::FieldCall);
        }
        state.last_field = Some(index);
        state.after_value = true;
    }

    fn any_word(&mut self, state: &mut State<'a>, place: Place, index: usize) {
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
            Word::Value => {
                if state.mode() == Start {
                    state.set_mode(Expression);
                }
                state.after_value = true;
            }
            Word::Statement => self.statement(state, index),
        }
    }

    fn statement(&mut self, state: &mut State<'a>, index: usize) {
        let text = self.code.text(index);
        // `asm goto (...)`
        if state.expected == Expected::Parentheses(Kind::Assembly) {
            return;
        }
        state.restart();
        state.set_mode(Mode::Expression);
        match &*text {
            b"else" | b"do" => state.set_mode(Mode::Start),
            b"if" | b"while" | b"switch" => {
                state.expected = Expected::Parentheses(Kind::Condition);
            }
            b"for" => state.expected = Expected::Parentheses(Kind::ForHead),
            b"goto" => state.expected = Expected::Label,
            _ => {}
        }
    }

    fn name(&mut self, state: &mut State<'a>, place: Place, index: usize) {
        use Mode::*;
        if state.expected == Expected::Label {
            state.expected = Expected::Nothing;
            state.after_value = true;
            return;
        }
        if let Some(tag) = state.tag {
            match tag {
                // `struct a;`, or a type of the function.
                Tag::Used(kind)
                    if self.declared(index).is_some()
                        || state.local(&self.tag_name(kind, index)).is_some() =>
                {
                    state.tag = None;
                }
                Tag::Used(kind) => {
                    state.tag = None;
                    if self.next_is(place, &["("]) && self.code.is_upper(index) {
                        self.macro_name(state, place, index);
                    } else {
                        self.found(state, index, kind);
                    }
                }
                Tag::Defined { kind, name } if name == Some(index) => {
                    let mut around = state.frames.iter();
                    if let Some(block) = around.rposition(|frame| frame.kind == Kind::Block) {
                        state.declare(self.tag_name(kind, index).into(), block + 1);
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
            && state.local(&self.code.text(index)).is_none();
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
    fn start(&mut self, state: &mut State<'a>, place: Place, index: usize) {
        use Mode::*;
        let is_alone = self.next_is(place, &[",", ")"]);
        let is_before_colon = self.next_is(place, &[":"]);
        let mode = match state.kind() {
            Kind::File | Kind::Fields => BeforeType,
            // A label.
            Kind::Block if is_before_colon => return,
            Kind::Block | Kind::ForHead => {
                if self.starts_declaration(state, place, index) {
                    let name = self.code.text(index);
                    state
                        .locals
                        .retain(|local| local.is_type || local.name != name);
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
            Kind::Parameters { has_code: true } if is_alone => {
                state.declare(self.code.text(index), state.frames.len());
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
                        state.declare(self.code.text(index), 1);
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
    fn enum_value(&mut self, state: &mut State<'a>, place: Place, index: usize) {
        if self.next_is(place, &["("]) {
            self.macro_name(state, place, index);
        } else if let Some(block) = state
            .frames
            .iter()
            .rposition(|frame| frame.kind == Kind::Block)
        {
            state.declare(self.code.text(index), block + 1);
        } else if self.declared(index).is_none() {
            self.macro_name(state, place, index);
        }
        state.set_mode(Mode::AfterName);
    }

    fn before_type(&mut self, state: &mut State<'a>, place: Place, index: usize) {
        match self.declared(index) {
            Some(DeclarationKind::MacroUse) => {
                state.set_mode(Mode::Expression);
                return self.value(state, place, index);
            }
            Some(_) => return self.before_name(state, place, index),
            None => {}
        }
        // `auto a = b;`
        if matches!(state.kind(), Kind::Block | Kind::ForHead) && self.next_is(place, &["="]) {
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
        if state.local(&self.code.text(index)).is_none() {
            self.found(state, index, UseKind::Type);
        }
        state.set_mode(Mode::BeforeName);
    }

    fn before_name(&mut self, state: &mut State<'a>, place: Place, index: usize) {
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
                    .is_some_and(|previous| self.code.is(previous, "}"));
            // A field is never a function: `foo_t X(a);`
            let is_call = state.kind() == Kind::Fields && self.next_is(place, &["("]);
            let is_name = is_name && !is_attribute && !is_call;
            let Some(depth) = depth.filter(|_| is_name) else {
                return self.macro_name(state, place, index);
            };
            // `extern int a;` and `int f(void);` inside a function name something global.
            let is_function = !matches!(state.kind(), Kind::Declarator | Kind::Parameters { .. })
                && self.next_is(place, &["("]);
            if state.frames[around].kind != Kind::Fields
                && !state.frames[around].is_extern
                && !is_function
            {
                state.declare(self.code.text(index), depth);
            }
        }
        state.has_code = declared == Some(DeclarationKind::Function) && self.region_has_code(state);
        state.set_mode(Mode::AfterName);
        state.after_declared_name = true;
        state.after_value = true;
    }

    /// A word that C doesn't expect here.
    fn macro_name(&mut self, state: &mut State<'a>, place: Place, index: usize) {
        // `int __attribute (*a)(void);`
        let is_attribute = state.mode() == Mode::BeforeName
            && self.code.is_reserved(index)
            && self.is_declarator(state, place);
        if self.next_is(place, &["("]) && !is_attribute {
            self.found(state, index, UseKind::Call);
            state.expected = Expected::Parentheses(Kind::Arguments(Callee::Any));
        } else {
            self.found(state, index, UseKind::Macro);
        }
        state.after_declared_name = false;
    }

    /// A name in an expression.
    fn value(&mut self, state: &mut State<'a>, place: Place, index: usize) {
        state.after_value = true;
        let decided = state.decided.take_if(|(name, _)| *name == index);
        let text = self.code.text(index);
        let is_called = self.next_is(place, &["("]);
        if let Some(local) = state.local(&text) {
            if !local.is_type && (is_called || self.is_called_later(state, place)) {
                self.found(state, index, UseKind::PointerCall);
                self.found.list.last_mut().expect("just added").is_local = true;
            }
            return;
        }
        // The labels of `asm goto`.
        if state.kind() == Kind::Assembly && state.top().questions > 3 {
            return;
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
                self.lone_arguments.insert(self.code.tokens[index].start);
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
            let between = source.bytes().get(first.name.end..second.name.start);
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
        let mut votes: HashMap<_, isize> = HashMap::new();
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
        let mut types = HashSet::new();
        let mut values = HashSet::new();
        for used in &self.found.list {
            match used.kind {
                UseKind::Type => _ = types.insert(source.text(&used.name)),
                UseKind::Value if self.lone_arguments.contains(&used.name.start) => {}
                UseKind::Value | UseKind::Call => _ = values.insert(source.text(&used.name)),
                _ => {}
            }
        }
        for used in &mut self.found.list {
            let is_unclear = used.kind == UseKind::ValueOrType;
            let can_be_type = self.possible_types.contains(&used.name.start);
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
