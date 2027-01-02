//! Reads the types, and measures them.

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use c_linker::types::Spot;
use c_linker::{Kind, Place};
use c_parser::{TokenKind, UseKind};

use super::target::{Number, Word};
use super::{Answer, FieldAt, Layout, MAYBE, Measurer, Size, Why};
use crate::expand::{Piece, pieces};

/// A type, from where it is written.
#[derive(Clone, Debug)]
pub(crate) struct Type {
    pub file: Spot,
    pub base: Base,
    /// From the name to the outside: `int *a[3]` is an array, then a pointer.
    pub derived: Vec<Derived>,
    /// `__attribute__((aligned(8)))` on a `typedef`.
    pub align: Option<u64>,
    /// What is `const`: the bit 0 is for the base, the bit 1 for what is made from it, and so on until the name.
    pub consts: u32,
    /// What its function takes, when it has one.
    pub takes: Option<Takes>,
}

/// How many arguments a function takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Takes {
    pub count: usize,
    /// `...`
    pub is_open: bool,
}

impl Takes {
    /// From what is between its parentheses. `None` for `()`, that says nothing.
    fn read(inside: &[Piece]) -> Option<Self> {
        if inside.is_empty() || inside.iter().any(|piece| piece.is(MAYBE)) {
            return None;
        }
        let all = parts(inside);
        let is_open = all
            .last()
            .is_some_and(|last| last.len() == 1 && last[0].is("..."));
        let is_nothing = inside.len() == 1 && inside[0].is("void");
        Some(Self {
            count: if is_nothing {
                0
            } else {
                all.len() - usize::from(is_open)
            },
            is_open,
        })
    }

    pub fn accepts(self, given: usize) -> bool {
        given == self.count || self.is_open && given > self.count
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Derived {
    Pointer,
    /// `None` for `a[]`.
    Array(Option<u64>),
    Function,
}

#[derive(Clone, Debug)]
pub(crate) enum Base {
    Void,
    Number(Number),
    /// A `typedef`.
    Name(String),
    /// `struct a`
    Tag(UseKind, String),
    Body(Rc<Body>),
}

/// `struct a { ... }`
#[derive(Debug)]
pub(crate) struct Body {
    pub kind: UseKind,
    pub name: Option<String>,
    /// What is between the braces.
    pub code: Vec<Piece>,
    marks: Marks,
    /// `#pragma pack(1)`
    pack: Option<u64>,
}

/// The attributes that change the size.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Marks {
    is_packed: bool,
    align: Option<u64>,
    /// `vector_size(16)`
    vector: Option<u64>,
    /// `mode(DI)`
    mode: Option<u64>,
    /// As the one of a [`Type`].
    consts: u32,
    takes: Option<Takes>,
}

impl Marks {
    pub fn of_consts(consts: u32) -> Self {
        Self {
            consts,
            ..Self::default()
        }
    }

    pub fn add(&mut self, other: Self) {
        self.is_packed |= other.is_packed;
        self.align = self.align.max(other.align);
        self.vector = self.vector.or(other.vector);
        self.mode = self.mode.or(other.mode);
        self.consts |= other.consts;
        self.takes = self.takes.or(other.takes);
    }
}

/// Reads some code from its start.
#[derive(Clone, Copy)]
pub(crate) struct Reader<'c> {
    pub code: &'c [Piece],
    pub at: usize,
}

impl<'c> Reader<'c> {
    pub fn new(code: &'c [Piece]) -> Self {
        Self { code, at: 0 }
    }

    pub fn text(&self) -> &'c str {
        self.code.get(self.at).map_or("", |piece| &piece.text)
    }

    pub fn after(&self) -> &'c str {
        self.code.get(self.at + 1).map_or("", |piece| &piece.text)
    }

    pub fn is_word(&self) -> bool {
        let piece = self.code.get(self.at);
        piece.is_some_and(|piece| piece.kind == TokenKind::Word)
    }

    pub fn is_end(&self) -> bool {
        self.at >= self.code.len()
    }

    pub fn take(&mut self, text: &str) -> bool {
        let is_there = !self.is_end() && self.text() == text;
        self.at += usize::from(is_there);
        is_there
    }

    pub fn expect(&mut self, text: &str) -> Answer<()> {
        self.take(text).then_some(()).ok_or(self.why())
    }

    /// Why the code is not what it should be there.
    pub fn why(&self) -> Why {
        match self.text() {
            MAYBE => Why::Build,
            _ => Why::Unknown,
        }
    }

    /// What is between the brackets that start here, which are left behind.
    pub fn inside(&mut self) -> Answer<&'c [Piece]> {
        let start = self.at + 1;
        let mut depth = 0;
        while let Some(piece) = self.code.get(self.at) {
            self.at += 1;
            if piece.kind != TokenKind::Symbol {
                continue;
            }
            match &*piece.text {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                return Ok(&self.code[start..self.at - 1]);
            }
        }
        Err(Why::Unknown)
    }
}

impl Piece {
    pub(crate) fn mark(text: &str) -> Self {
        let mut found = pieces(b";").remove(0);
        text.clone_into(&mut found.text);
        found.at = None;
        found
    }
}

/// The words of a type that change nothing here.
fn is_qualifier(word: &str) -> bool {
    matches!(
        word,
        "const"
            | "volatile"
            | "restrict"
            | "__restrict"
            | "__restrict__"
            | "static"
            | "extern"
            | "inline"
            | "__inline"
            | "__inline__"
            | "register"
            | "typedef"
            | "__extension__"
            | "_Thread_local"
            | "thread_local"
            | "__thread"
            | "constexpr"
            | "__const"
            | "__const__"
            | "__volatile"
            | "__volatile__"
            | "_Noreturn"
            | "noreturn"
    )
}

fn is_const_word(word: &str) -> bool {
    matches!(word, "const" | "__const" | "__const__" | "constexpr")
}

/// Of a level of a type. Deeper ones than 31 are never written.
fn bit(level: usize) -> u32 {
    1u32.checked_shl(level as u32).unwrap_or(0)
}

pub(crate) fn is_number_word(word: &str) -> bool {
    matches!(
        word,
        "char"
            | "short"
            | "int"
            | "long"
            | "float"
            | "double"
            | "signed"
            | "unsigned"
            | "__signed__"
            | "__signed"
            | "_Bool"
            | "void"
            | "__int128"
            | "__int128_t"
            | "__uint128_t"
    )
}

pub(crate) fn is_typeof(word: &str) -> bool {
    matches!(word, "typeof" | "__typeof__" | "__typeof" | "typeof_unqual")
}

fn is_name(piece: Option<&Piece>) -> bool {
    piece.is_some_and(|piece| piece.kind == TokenKind::Word)
}

/// A word that isn't known, where a type can't be. Its name says when it changes the size: `____cacheline_aligned`.
fn is_note(reader: &Reader) -> bool {
    let word = reader.text().to_ascii_lowercase();
    reader.is_word()
        && !["align", "pack", "vector", "mode"]
            .iter()
            .any(|one| word.contains(one))
}

fn tag_of(word: &str) -> Option<UseKind> {
    Some(match word {
        "struct" => UseKind::Struct,
        "union" => UseKind::Union,
        "enum" => UseKind::Enum,
        _ => return None,
    })
}

impl Type {
    pub fn number(file: Spot, number: Number) -> Self {
        Self {
            file,
            base: Base::Number(number),
            derived: Vec::new(),
            align: None,
            consts: 0,
            takes: None,
        }
    }

    /// What the only function in it takes.
    pub fn taken(&self) -> Option<Takes> {
        let functions = self.derived.iter().filter(|one| **one == Derived::Function);
        self.takes.filter(|_| functions.count() == 1)
    }

    pub fn has_body(&self) -> bool {
        self.derived.is_empty() && matches!(self.base, Base::Body(_))
    }

    /// The type of `*a` or `a[0]`.
    pub fn inside(mut self) -> Answer<Self> {
        match self.derived.first() {
            Some(Derived::Pointer | Derived::Array(_)) => {
                self.derived.remove(0);
                self.align = None;
                Ok(self)
            }
            _ => Err(Why::Unknown),
        }
    }

    pub fn pointer(mut self) -> Self {
        self.consts = self.known_consts();
        self.derived.insert(0, Derived::Pointer);
        self
    }

    /// Without what was `const` in something that isn't there any more.
    pub fn known_consts(&self) -> u32 {
        self.consts & (bit(self.derived.len() + 1).wrapping_sub(1))
    }

    /// Whether nothing can write in it. An array is as its elements.
    pub fn is_const(&self) -> bool {
        let arrays = self.derived.iter();
        let arrays = arrays.take_while(|one| matches!(one, Derived::Array(_)));
        let top = self.derived.len();
        (top - arrays.count()..=top).any(|level| self.consts & bit(level) != 0)
    }

    /// An array that is `const`, before it becomes a pointer.
    pub fn with_const_elements(mut self) -> Self {
        let level = self.derived.len();
        self.consts = self.known_consts() & !bit(level) | bit(level.saturating_sub(1));
        self
    }

    /// The type of a value that is read from it.
    pub fn without_const(mut self) -> Self {
        self.consts = self.known_consts() & !bit(self.derived.len());
        self
    }
}

/// A type without its `typedef`s nor its qualifiers, to compare it with another one.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Shape {
    base: ShapeBase,
    derived: Vec<Derived>,
}

#[derive(Clone, Debug, PartialEq)]
enum ShapeBase {
    Void,
    Number(Number),
    /// It can also be the number that keeps it.
    Enum,
    Tag(UseKind, String),
    /// A structure without a name.
    At(Spot, usize),
}

/// What a function takes and gives.
pub(crate) struct Signature {
    pub result: Shape,
    /// `None` for `int f()`, that says nothing.
    pub parameters: Option<Vec<Shape>>,
    /// `...`
    pub is_open: bool,
}

/// The same, without comparing anything.
pub(crate) struct TypedSignature {
    pub result: Type,
    pub parameters: Option<Vec<Type>>,
    pub is_open: bool,
}

/// What is before the `{` of a function.
pub(crate) struct Head {
    pub result: Type,
    /// The offset of each name, and its type.
    pub parameters: Option<Vec<(Option<usize>, Answer<Type>)>>,
    pub is_open: bool,
}

/// An array, or a function, that is given to a function is a pointer.
pub(crate) fn as_parameter(derived: &mut Vec<Derived>) {
    match derived.first() {
        Some(Derived::Array(_)) => derived[0] = Derived::Pointer,
        Some(Derived::Function) => derived.insert(0, Derived::Pointer),
        _ => {}
    }
}

/// What is between the commas that are in no bracket. One empty part when there is nothing.
pub(crate) fn parts(code: &[Piece]) -> Vec<&[Piece]> {
    let mut found = Vec::new();
    let (mut start, mut depth) = (0, 0);
    for (at, piece) in code.iter().enumerate() {
        if piece.kind != TokenKind::Symbol {
            continue;
        }
        match &*piece.text {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth -= 1,
            "," if depth == 0 => {
                found.push(&code[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    found.push(&code[start..]);
    found
}

impl Shape {
    pub fn is_same(&self, other: &Self) -> bool {
        let is_number = |one: &Self| matches!(one.base, ShapeBase::Number(number) if number.size == 4 && !number.is_float);
        let is_enum = |one: &Self| one.base == ShapeBase::Enum;
        self.derived == other.derived
            && (self.base == other.base
                || is_enum(self) && is_number(other)
                || is_number(self) && is_enum(other))
    }
}

impl Measurer<'_, '_> {
    fn shape(&self, kind: Type) -> Answer<Shape> {
        let kind = self.plain(kind)?;
        let base = match &kind.base {
            Base::Void => ShapeBase::Void,
            Base::Number(number) => ShapeBase::Number(*number),
            Base::Name(_) => return Err(Why::Unknown),
            Base::Tag(UseKind::Enum, _) => ShapeBase::Enum,
            Base::Body(body) if body.kind == UseKind::Enum => ShapeBase::Enum,
            Base::Tag(tag, name) => ShapeBase::Tag(*tag, name.clone()),
            Base::Body(body) => match &body.name {
                Some(name) => ShapeBase::Tag(body.kind, name.clone()),
                None => {
                    let first = body.code.first().and_then(|piece| piece.at);
                    ShapeBase::At(kind.file, first.ok_or(Why::Unknown)?)
                }
            },
        };
        let derived = kind.derived.iter().map(|one| match one {
            // `int a[3]` and `int a[]` can be the same.
            Derived::Array(_) => Derived::Array(None),
            other => *other,
        });
        Ok(Shape {
            base,
            derived: derived.collect(),
        })
    }

    /// Whether two names are declared with types that are never the same.
    pub fn is_other_type(&self, file: Spot, one: Place, other: Place) -> bool {
        let shape = |place| self.typed(file, place).and_then(|kind| self.shape(kind));
        match (shape(one), shape(other)) {
            (Ok(one), Ok(other)) => !one.is_same(&other),
            _ => false,
        }
    }

    /// What a function takes and gives, from the code before its `{`.
    pub fn signature(&self, file: Spot, head: Range<usize>, place: Place) -> Answer<Signature> {
        let found = self.typed_signature(file, head, place)?;
        let parameters = found.parameters.map(|list| {
            let shapes = list.into_iter().map(|kind| {
                let mut shape = self.shape(kind)?;
                // The array can be in a `typedef`.
                as_parameter(&mut shape.derived);
                Ok(shape)
            });
            shapes.collect::<Answer<Vec<Shape>>>()
        });
        Ok(Signature {
            result: self.shape(found.result)?,
            parameters: parameters.transpose()?,
            is_open: found.is_open,
        })
    }

    /// The same, with the types as they are written.
    pub fn typed_signature(
        &self,
        file: Spot,
        head: Range<usize>,
        place: Place,
    ) -> Answer<TypedSignature> {
        let project = self.known.project_of(file);
        let declared = project.declared(place);
        let code = self.code(file, head, declared.start())?;
        if code.iter().any(|piece| piece.text == MAYBE) {
            return Err(Why::Build);
        }
        let found = self.signature_of(file, &code, project.name(declared.name()))?;
        let parameters = found.parameters.map(|list| {
            let kinds = list.into_iter().map(|(_, kind)| kind);
            kinds.collect::<Answer<Vec<Type>>>()
        });
        Ok(TypedSignature {
            result: found.result,
            parameters: parameters.transpose()?,
            is_open: found.is_open,
        })
    }

    /// From the code without its macros. A parameter that isn't understood says nothing of the others.
    pub fn signature_of(&self, file: Spot, code: &[Piece], name: &str) -> Answer<Head> {
        let mut reader = Reader::new(code);
        let (base, marks) = self.specifiers(file, &mut reader)?;
        let (own, mut derived, own_marks) = self.declarator(file, &mut reader)?;
        if own.is_none_or(|own| own.text != name) || derived.first() != Some(&Derived::Function) {
            return Err(Why::Unknown);
        }
        derived.remove(0);
        let marks = Marks {
            consts: own_marks.consts,
            ..marks
        };
        let mut found = Head {
            result: self.with(&base, derived, &marks)?,
            parameters: None,
            is_open: false,
        };
        let at = (0..code.len())
            .find(|&at| {
                code[at].text == name && code.get(at + 1).is_some_and(|next| next.text == "(")
            })
            .ok_or(Why::Unknown)?;
        let inside = Reader { code, at: at + 1 }.inside()?;
        let mut parameters = Vec::new();
        for one in parts(inside) {
            match one {
                [] => return Ok(found),
                [only] if only.text == "..." => found.is_open = true,
                [only] if only.text == "void" => {}
                _ => parameters.push(self.parameter(file, one)),
            }
        }
        found.parameters = Some(parameters);
        Ok(found)
    }

    /// The offset of the name of a parameter, and its type.
    fn parameter(&self, file: Spot, code: &[Piece]) -> (Option<usize>, Answer<Type>) {
        let mut reader = Reader::new(code);
        let mut at = None;
        let mut read = || {
            let (base, mut marks) = self.specifiers(file, &mut reader)?;
            let (own, derived, own_marks) = self.declarator(file, &mut reader)?;
            at = own.and_then(|own| own.at);
            if !reader.is_end() {
                return Err(reader.why());
            }
            marks.add(own_marks);
            let mut kind = self.with(&base, derived, &marks)?;
            as_parameter(&mut kind.derived);
            Ok(kind)
        };
        let kind = read();
        (at, kind)
    }

    /// Whether a type starts there.
    pub(crate) fn is_type(&self, file: Spot, reader: &Reader) -> bool {
        let word = reader.text();
        if is_number_word(word) || tag_of(word).is_some() || is_typeof(word) {
            return true;
        }
        if is_qualifier(word) || word == "_Atomic" || word == "__attribute__" {
            return true;
        }
        let is_local = self.locals.iter().any(|(name, _)| name == word);
        reader.is_word()
            && !is_local
            && (self
                .find(file, word, UseKind::Type)
                .is_ok_and(|found| !found.is_empty())
                || self.target.standard(word).is_some())
    }

    /// `__attribute__((...))`, `_Alignas(8)`, or `[[...]]`. `false` when there is none.
    fn mark(&self, file: Spot, reader: &mut Reader, marks: &mut Marks) -> Answer<bool> {
        match reader.text() {
            "_Alignas" | "alignas" => {
                reader.at += 1;
                let inside = reader.inside()?;
                let align = if self.is_type(file, &Reader::new(inside)) {
                    self.size(&self.type_name(file, inside)?)?.align
                } else {
                    self.positive(file, inside)?
                };
                marks.align = marks.align.max(Some(align));
            }
            "[" if reader.after() == "[" => {
                reader.inside()?;
            }
            "__attribute__" | "__attribute" => {
                reader.at += 1;
                let mut list = Reader::new(reader.inside()?);
                let mut list = Reader::new(list.inside()?);
                while !list.is_end() {
                    let name = list.text().trim_matches('_').to_owned();
                    list.at += 1;
                    let given = if list.text() == "(" {
                        list.inside()?
                    } else {
                        &[]
                    };
                    match &*name {
                        "packed" => marks.is_packed = true,
                        "aligned" => {
                            // Alone, it is the biggest one of the processor.
                            let align = if given.is_empty() {
                                16
                            } else {
                                self.positive(file, given)?
                            };
                            marks.align = marks.align.max(Some(align));
                        }
                        "vector_size" => marks.vector = Some(self.positive(file, given)?),
                        "mode" => {
                            let mode = given.first().map(|piece| piece.text.trim_matches('_'));
                            marks.mode = Some(match mode {
                                Some("QI" | "byte") => 1,
                                Some("HI") => 2,
                                Some("SI") => 4,
                                Some("DI") => 8,
                                Some("TI") => 16,
                                Some("word" | "pointer") => self.target.pointer(),
                                _ => return Err(Why::Unknown),
                            });
                        }
                        "ms_struct"
                        | "scalar_storage_order"
                        | "warn_if_not_aligned"
                        | "ext_vector_type" => {
                            return Err(Why::Unknown);
                        }
                        _ => {}
                    }
                    list.take(",");
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn positive(&self, file: Spot, code: &[Piece]) -> Answer<u64> {
        u64::try_from(self.constant(file, code)?).map_err(|_| Why::Unknown)
    }

    /// The type before the names that a declaration gives, and its attributes.
    pub(crate) fn specifiers(&self, file: Spot, reader: &mut Reader) -> Answer<(Type, Marks)> {
        self.step()?;
        let mut marks = Marks::default();
        let mut base: Option<Type> = None;
        let mut words: Vec<&str> = Vec::new();
        let plain = |base| Type {
            file,
            base,
            derived: Vec::new(),
            align: None,
            consts: 0,
            takes: None,
        };
        let mut is_const = false;
        loop {
            let word = reader.text();
            if self.mark(file, reader, &mut marks)? {
                continue;
            }
            if is_qualifier(word) {
                is_const |= is_const_word(word);
                reader.at += 1;
            } else if word == "_Atomic" {
                reader.at += 1;
                if reader.text() == "(" {
                    base = Some(self.type_name(file, reader.inside()?)?);
                }
            } else if is_number_word(word) && base.is_none() {
                reader.at += 1;
                words.push(word);
            } else if is_typeof(word) && base.is_none() && words.is_empty() {
                reader.at += 1;
                let inside = reader.inside()?;
                base = Some(if self.is_type(file, &Reader::new(inside)) {
                    self.type_name(file, inside)?
                } else {
                    self.type_of(file, inside)?
                });
            } else if let Some(kind) = tag_of(word).filter(|_| base.is_none() && words.is_empty()) {
                reader.at += 1;
                let mut own = Marks::default();
                while self.mark(file, reader, &mut own)? {}
                let name = reader.is_word().then(|| reader.text().to_owned());
                reader.at += usize::from(name.is_some());
                if reader.text() == ":" && kind == UseKind::Enum {
                    // `enum a : char { ... }`, of C23.
                    reader.at += 1;
                    base = Some(self.specifiers(file, reader)?.0);
                    if reader.text() == "{" {
                        reader.inside()?;
                    }
                    continue;
                }
                if reader.text() != "{" {
                    base = Some(plain(Base::Tag(kind, name.ok_or(reader.why())?)));
                    continue;
                }
                let open = reader.code[reader.at].at;
                let code = reader.inside()?.to_vec();
                // Those that are just after it are for the structure too.
                while self.mark(file, reader, &mut own)? {}
                base = Some(plain(Base::Body(Rc::new(Body {
                    kind,
                    name,
                    code,
                    marks: own,
                    pack: open.and_then(|open| self.pack_at(file, open)),
                }))));
            } else if base.is_none() && words.is_empty() && self.is_note_of_type(file, reader) {
                reader.at += 1;
            } else if reader.is_word() && base.is_none() && words.is_empty() {
                base = Some(plain(Base::Name(word.to_owned())));
                reader.at += 1;
            } else {
                break;
            }
        }
        let mut found = match base {
            Some(base) => base,
            None => plain(self.number(&words).ok_or(reader.why())?),
        };
        if let Some(size) = marks.mode {
            let is_unsigned = words.contains(&"unsigned");
            found = Type::number(file, self.target.integer(size, is_unsigned));
        }
        if is_const {
            found.consts |= bit(found.derived.len());
        }
        Ok((found, marks))
    }

    /// `__shared int a`
    fn is_note_of_type(&self, file: Spot, reader: &Reader) -> bool {
        let next = Reader {
            at: reader.at + 1,
            ..*reader
        };
        is_note(reader) && !self.is_type(file, reader) && self.is_type(file, &next)
    }

    /// `unsigned long int`
    fn number(&self, words: &[&str]) -> Option<Base> {
        let count = |word: &str| words.iter().filter(|one| **one == word).count();
        let is_unsigned = count("unsigned") > 0;
        let target = self.target;
        let float = |size: u64, align: u64| Number {
            size,
            align,
            is_unsigned: false,
            is_float: true,
            word: Word::Fixed,
        };
        if words.is_empty() {
            return None;
        }
        Some(Base::Number(if count("void") > 0 {
            return Some(Base::Void);
        } else if count("_Bool") > 0 {
            Number::new(1, true).written(Word::Bool)
        } else if count("char") > 0 {
            Number::new(1, is_unsigned)
        } else if count("short") > 0 {
            Number::new(2, is_unsigned)
        } else if count("float") > 0 {
            float(4, 4)
        } else if count("double") > 0 {
            match (count("long") > 0, target.bits) {
                (false, _) => float(8, target.long_long),
                (true, 64) => float(16, 16),
                // Each processor of 32 bits has its own.
                (true, _) => return None,
            }
        } else if words.iter().any(|word| word.contains("int128")) {
            Number::new(16, is_unsigned || count("__uint128_t") > 0)
        } else {
            match count("long") {
                0 => Number::new(4, is_unsigned).written(Word::Int),
                1 => target.long(is_unsigned).written(Word::Long),
                _ => target.integer(8, is_unsigned).written(Word::LongLong),
            }
        }))
    }

    /// `*a[3]`: the name, what it adds to the type, and its attributes.
    pub(crate) fn declarator<'c>(
        &self,
        file: Spot,
        reader: &mut Reader<'c>,
    ) -> Answer<(Option<&'c Piece>, Vec<Derived>, Marks)> {
        self.step()?;
        let mut marks = Marks::default();
        let mut pointers = 0;
        loop {
            if self.mark(file, reader, &mut marks)? {
                continue;
            }
            match reader.text() {
                "*" => pointers += 1,
                "^" => return Err(Why::Unknown),
                word if is_const_word(word) => marks.consts |= bit(pointers),
                word if is_qualifier(word) || word == "_Atomic" => {}
                // `void __user *a`, or `__u32 __bitwise __le32`: it only says how to use it.
                word if is_note(reader)
                    && (reader.after() == "*"
                        || word.starts_with('_') && is_name(reader.code.get(reader.at + 1))) => {}
                _ => break,
            }
            reader.at += 1;
        }
        let mut name = None;
        let mut derived = Vec::new();
        let mut inner = Marks::default();
        let is_group = reader.text() == "("
            && (matches!(reader.after(), "*" | "(" | "__attribute__")
                || reader.code.get(reader.at + 2).is_some_and(|piece| {
                    let mut inside = *reader;
                    inside.at += 1;
                    piece.text == ")" && inside.is_word() && !self.is_type(file, &inside)
                }));
        if is_group {
            let mut inside = Reader::new(reader.inside()?);
            let (own, first, own_marks) = self.declarator(file, &mut inside)?;
            if !inside.is_end() {
                return Err(inside.why());
            }
            inner = own_marks;
            name = own;
            derived = first;
        } else if reader.is_word() {
            name = reader.code.get(reader.at);
            reader.at += 1;
        }
        let inside = derived.len();
        loop {
            match reader.text() {
                "[" if reader.after() != "[" => {
                    let inside = reader.inside()?;
                    let mut size = Reader::new(inside);
                    while is_qualifier(size.text()) {
                        size.at += 1;
                    }
                    let code = &inside[size.at..];
                    derived.push(Derived::Array(match code {
                        [] => None,
                        code => Some(self.positive(file, code)?),
                    }));
                }
                "(" => {
                    marks.takes = Takes::read(reader.inside()?);
                    derived.push(Derived::Function);
                }
                _ => break,
            }
        }
        derived.extend((0..pointers).map(|_| Derived::Pointer));
        inner.consts = inner
            .consts
            .checked_shl((derived.len() - inside) as u32)
            .unwrap_or(0);
        marks.add(inner);
        loop {
            if self.mark(file, reader, &mut marks)? {
                continue;
            }
            // `int a asm("b");`, or a word that only says how to use it.
            let is_asm = matches!(reader.text(), "asm" | "__asm__" | "__asm");
            if !is_asm && (name.is_none() || !is_note(reader)) {
                break;
            }
            reader.at += 1;
            if reader.text() == "(" {
                reader.inside()?;
            }
        }
        Ok((name, derived, marks))
    }

    pub(crate) fn with(&self, base: &Type, derived: Vec<Derived>, marks: &Marks) -> Answer<Type> {
        let mut found = base.clone();
        let level = found.derived.len();
        let own = marks.consts.checked_shl(level as u32).unwrap_or(0);
        found.consts = found.known_consts() | own;
        found.derived.splice(0..0, derived);
        if let Some(size) = marks.vector {
            found = Type::number(base.file, Number::new(size, false).written(Word::Vector));
        }
        if let Some(size) = marks.mode {
            found = Type::number(base.file, self.target.integer(size, false));
        }
        found.align = marks.align.or(found.align);
        found.takes = marks.takes.or(found.takes);
        Ok(found)
    }

    /// `struct a *`, between the parentheses of a cast or of `sizeof`.
    pub(crate) fn type_name(&self, file: Spot, code: &[Piece]) -> Answer<Type> {
        let mut reader = Reader::new(code);
        let (base, mut marks) = self.specifiers(file, &mut reader)?;
        let (_, derived, own) = self.declarator(file, &mut reader)?;
        if !reader.is_end() {
            return Err(reader.why());
        }
        marks.add(own);
        self.with(&base, derived, &marks)
    }

    pub(crate) fn base(&self, file: Spot, code: &[Piece]) -> Answer<(Type, Marks)> {
        self.specifiers(file, &mut Reader::new(code))
    }

    /// The type of one of the names that some code declares.
    fn declared(&self, file: Spot, code: &[Piece], name: &str) -> Answer<Type> {
        let mut reader = Reader::new(code);
        let (base, marks) = self.specifiers(file, &mut reader)?;
        while !reader.is_end() {
            let (own, derived, mut own_marks) = self.declarator(file, &mut reader)?;
            if own.is_some_and(|own| own.text == name) {
                own_marks.add(marks);
                let mut found = self.with(&base, derived, &own_marks)?;
                // `int a[] = { 1, 2 };`
                if found.derived.first() == Some(&Derived::Array(None)) && reader.take("=") {
                    found.derived[0] = Derived::Array(Some(self.count(&mut reader)?));
                }
                return Ok(found);
            }
            // The value of another name.
            while !reader.is_end() && !matches!(reader.text(), "," | ";") {
                match reader.text() {
                    "(" | "[" | "{" => {
                        reader.inside()?;
                    }
                    MAYBE => return Err(Why::Build),
                    _ => reader.at += 1,
                }
            }
            if !reader.take(",") {
                break;
            }
        }
        Err(reader.why())
    }

    /// How many elements a list has, or a text.
    pub(crate) fn count(&self, reader: &mut Reader) -> Answer<u64> {
        let texts = reader.code[reader.at..].iter();
        let texts = texts.take_while(|piece| piece.kind == TokenKind::String);
        let sizes: Option<Vec<u64>> = texts.map(super::value::text_size).collect();
        let sizes = sizes.ok_or(Why::Unknown)?;
        if !sizes.is_empty() {
            reader.at += sizes.len();
            // `"%" PRIu64`, when nothing says what it is.
            if reader.is_word() {
                return Err(Why::Unknown);
            }
            return Ok(sizes.iter().sum::<u64>() - (sizes.len() as u64 - 1));
        }
        if reader.text() != "{" {
            return Err(reader.why());
        }
        let mut inside = Reader::new(reader.inside()?);
        let mut count = 0;
        while !inside.is_end() {
            // `[RED] = 1` can be anywhere.
            if inside.text() == "[" || inside.text() == MAYBE {
                return Err(inside.why());
            }
            count += 1;
            while !inside.is_end() && inside.text() != "," {
                match inside.text() {
                    "(" | "[" | "{" => {
                        inside.inside()?;
                    }
                    MAYBE => return Err(Why::Build),
                    _ => inside.at += 1,
                }
            }
            inside.take(",");
        }
        Ok(count)
    }

    pub(crate) fn of_declaration(&self, file: Spot, code: &[u8], name: &str) -> Answer<Type> {
        let mut code = pieces(code);
        for piece in &mut code {
            piece.at = None;
        }
        let code = self.expander(file).replaced(code).ok_or(Why::Unknown)?;
        self.declared(file, &code, name)
    }

    /// The type of a variable or of a `typedef`.
    pub(crate) fn typed(&self, file: Spot, place: Place) -> Answer<Type> {
        self.deeper(|| {
            let declared = self.known.project_of(file).declared(place);
            let code = self.code(file, declared.range(), declared.start())?;
            self.declared(
                file,
                &code,
                self.known.project_of(file).name(declared.name()),
            )
        })
    }

    /// The same type without any `typedef`: a number, a structure, or something made from them.
    pub(crate) fn plain(&self, kind: Type) -> Answer<Type> {
        let Base::Name(name) = &kind.base else {
            return Ok(kind);
        };
        self.deeper(|| {
            let found = self.find(kind.file, name, UseKind::Type)?;
            let is_own = found.iter().any(|(file, _)| !file.is_system);
            if !is_own && let Some(number) = self.target.standard(name) {
                let base = Type::number(kind.file, number);
                let marks = Marks::of_consts(kind.known_consts());
                return self.with(&base, kind.derived.clone(), &marks);
            }
            let [(file, place)] = found[..] else {
                return Err(if is_own { Why::Build } else { Why::Unknown });
            };
            self.is_known(file)?;
            let base = self.typed(file, place)?;
            let marks = Marks {
                align: kind.align,
                consts: kind.known_consts(),
                takes: kind.takes,
                ..Marks::default()
            };
            let mut found = self.plain(self.with(&base, kind.derived.clone(), &marks)?)?;
            // The name can be for something else on another computer.
            if let Base::Number(number) = &mut found.base {
                number.word = match number.word {
                    Word::Long => Word::Pointer,
                    Word::LongLong => Word::Fixed,
                    word => word,
                };
            }
            Ok(found)
        })
    }

    /// The headers of this computer are for its own processor.
    fn is_known(&self, file: Spot) -> Answer<()> {
        let is_right = !file.is_system || self.target.bits == 64;
        is_right.then_some(()).ok_or(Why::Unknown)
    }

    /// The same answer for all the things that a name can be.
    fn all<T: PartialEq>(
        &self,
        file: Spot,
        name: &str,
        kind: UseKind,
        answer: impl Fn(Spot, Place) -> Answer<T>,
    ) -> Answer<T> {
        let places = self.find(file, name, kind)?;
        let mut found = None;
        for &(file, place) in &*places {
            self.is_known(file)?;
            let own = answer(file, place)?;
            if found.as_ref().is_some_and(|found| *found != own) {
                return Err(Why::Build);
            }
            found = Some(own);
        }
        found.ok_or(Why::Unknown)
    }

    pub(crate) fn size(&self, kind: &Type) -> Answer<Size> {
        let with = |size: Size| Size {
            align: kind.align.unwrap_or(size.align),
            ..size
        };
        let pointer = self.target.pointer();
        match kind.derived.first() {
            Some(Derived::Pointer) => {
                return Ok(with(Size {
                    size: pointer,
                    align: pointer,
                }));
            }
            Some(Derived::Array(count)) => {
                let mut inside = kind.clone().inside()?;
                inside.align = None;
                let one = self.size(&inside)?;
                let size = one
                    .size
                    .checked_mul(count.unwrap_or(0))
                    .ok_or(Why::Unknown)?;
                return Ok(with(Size {
                    size,
                    align: one.align,
                }));
            }
            Some(Derived::Function) => return Err(Why::Unknown),
            None => {}
        }
        let found = match &kind.base {
            Base::Void => return Err(Why::Unknown),
            Base::Number(number) => Size {
                size: number.size,
                align: number.align,
            },
            Base::Name(name) => {
                let found = self.find(kind.file, name, UseKind::Type)?;
                let is_own = found.iter().any(|(file, _)| !file.is_system);
                if !is_own && let Some(number) = self.target.standard(name) {
                    Size {
                        size: number.size,
                        align: number.align,
                    }
                } else {
                    self.deeper(|| {
                        self.all(kind.file, name, UseKind::Type, |file, place| {
                            self.size(&self.typed(file, place)?)
                        })
                    })?
                }
            }
            Base::Tag(tag, name) => self.deeper(|| {
                self.all(kind.file, name, *tag, |file, place| {
                    let declared = self.known.project_of(file).declared(place);
                    let code = self.code(file, declared.range(), declared.start())?;
                    self.size(&self.body(self.base(file, &code)?.0)?)
                })
            })?,
            Base::Body(body) if body.kind == UseKind::Enum => {
                if body.marks.is_packed {
                    return Err(Why::Unknown);
                }
                let values = self.enum_values(kind.file, &body.code);
                let mut known = values.iter().filter_map(|(_, value)| value.as_ref().ok());
                let is_long =
                    |value: &i128| i32::try_from(*value).is_err() && u32::try_from(*value).is_err();
                match known.any(is_long) {
                    true => return Err(Why::Unknown),
                    false => Size { size: 4, align: 4 },
                }
            }
            Base::Body(_) => {
                let layout = self.layout(kind)?;
                layout.size.ok_or(layout.why.unwrap_or(Why::Unknown))?
            }
        };
        Ok(with(found))
    }

    /// The type of a field, and where it starts, in bits.
    pub(crate) fn field(&self, structure: &Type, name: &str) -> Answer<(Type, Option<u64>)> {
        let Base::Body(body) = &structure.base else {
            return Err(Why::Unknown);
        };
        let kind = self.field_type(structure.file, &body.code, name)?;
        let layout = self.layout(structure)?;
        let start = layout.fields.iter().find(|field| field.name == name);
        Ok((kind, start.map(|field| field.start)))
    }

    pub(crate) fn field_type(&self, file: Spot, code: &[Piece], name: &str) -> Answer<Type> {
        let mut reader = Reader::new(code);
        while !reader.is_end() {
            let start = reader.at;
            while !reader.is_end() && reader.text() != ";" {
                match reader.text() {
                    "(" | "[" | "{" => {
                        reader.inside()?;
                    }
                    _ => reader.at += 1,
                }
            }
            let one = &code[start..reader.at];
            reader.at += 1;
            if !one.iter().any(|piece| piece.text == name) {
                continue;
            }
            if let Ok(found) = self.declared(file, one, name) {
                return Ok(found);
            }
            // In a structure without a name, and that isn't a field itself.
            let mut inside = Reader::new(one);
            if let Ok((base, _)) = self.specifiers(file, &mut inside)
                && inside.is_end()
                && let Base::Body(body) = &base.base
                && let Ok(found) = self.field_type(file, &body.code, name)
            {
                return Ok(found);
            }
        }
        Err(Why::Unknown)
    }

    /// The place of a structure can also be `struct a;`.
    fn body(&self, kind: Type) -> Answer<Type> {
        match kind.base {
            Base::Body(_) => Ok(kind),
            _ => Err(Why::Unknown),
        }
    }

    /// The structure that a type is.
    pub(crate) fn structure(&self, kind: Type) -> Answer<Type> {
        let kind = self.plain(kind)?;
        if !kind.derived.is_empty() {
            return Err(Why::Unknown);
        }
        let Base::Tag(tag, name) = &kind.base else {
            return self.body(kind);
        };
        let found = self.find(kind.file, name, *tag)?;
        let [(file, place)] = found[..] else {
            return Err(Why::Build);
        };
        self.is_known(file)?;
        let declared = self.known.project_of(file).declared(place);
        let code = self.code(file, declared.range(), declared.start())?;
        self.body(self.base(file, &code)?.0)
    }

    pub(crate) fn layout(&self, kind: &Type) -> Answer<Rc<Layout>> {
        let Base::Body(body) = &kind.base else {
            return Err(Why::Unknown);
        };
        if body.kind == UseKind::Enum {
            return Err(Why::Unknown);
        }
        // The code of a structure is the same each time that its first field is at the same place.
        let key = body.code.iter().find_map(|piece| piece.at);
        let key = key.map(|at| (kind.file, at));
        if let Some(known) = key.and_then(|key| self.layouts.borrow().get(&key).cloned()) {
            return Ok(known);
        }
        let found = Rc::new(self.deeper(|| Ok(self.fields(kind.file, body)))?);
        if let Some(key) = key {
            self.layouts.borrow_mut().insert(key, found.clone());
        }
        Ok(found)
    }

    fn fields(&self, file: Spot, body: &Body) -> Layout {
        let mut layout = Layout {
            size: None,
            fields: Vec::new(),
            is_union: body.kind == UseKind::Union,
            why: None,
        };
        let mut place = Placing {
            end: 0,
            biggest: 0,
            align: 1,
            most: if body.marks.is_packed {
                Some(1)
            } else {
                body.pack
            },
            is_union: layout.is_union,
        };
        let mut reader = Reader::new(&body.code);
        while !reader.is_end() {
            if reader.take(";") {
                continue;
            }
            if let Err(why) = self.member(file, &mut reader, &mut place, &mut layout) {
                layout.why = Some(why);
                return layout;
            }
        }
        let align = place.align.max(body.marks.align.unwrap_or(1));
        let bytes = place.biggest.max(place.end).div_ceil(8);
        layout.size = Some(Size {
            size: bytes.next_multiple_of(align),
            align,
        });
        layout
    }

    /// `int a, b : 3;`
    fn member(
        &self,
        file: Spot,
        reader: &mut Reader,
        place: &mut Placing,
        layout: &mut Layout,
    ) -> Answer<()> {
        if matches!(reader.text(), "_Static_assert" | "static_assert") {
            reader.at += 1;
            reader.inside()?;
            return Ok(());
        }
        let (base, marks) = self.specifiers(file, reader)?;
        if matches!(reader.text(), ";" | "") {
            // Its fields are those of the structure around it.
            let Base::Body(body) = &base.base else {
                // `struct a;`, but `NAME;` is a macro that isn't known.
                let is_known = matches!(base.base, Base::Tag(..));
                return is_known.then_some(()).ok_or(Why::Unknown);
            };
            if body.name.is_some() || body.kind == UseKind::Enum {
                return Ok(());
            }
            let size = self.size(&base)?;
            let start = place.add(
                size.size * 8,
                marks.align.unwrap_or(size.align),
                marks.align,
                false,
            );
            for inside in &self.layout(&base)?.fields {
                layout.fields.push(FieldAt {
                    start: start + inside.start,
                    // In a `union`, they are at the same place.
                    is_inside: inside.is_inside || self.layout(&base)?.is_union,
                    ..inside.clone()
                });
            }
            return Ok(());
        }
        loop {
            let (name, derived, mut own) = self.declarator(file, reader)?;
            let width = if reader.take(":") {
                let start = reader.at;
                while !reader.is_end() && !matches!(reader.text(), "," | ";" | "__attribute__") {
                    match reader.text() {
                        "(" => {
                            reader.inside()?;
                        }
                        _ => reader.at += 1,
                    }
                }
                let width = self.positive(file, &reader.code[start..reader.at])?;
                while self.mark(file, reader, &mut own)? {}
                Some(width)
            } else {
                None
            };
            // Something isn't known about this field.
            if !matches!(reader.text(), "," | ";" | "") {
                return Err(reader.why());
            }
            own.add(marks);
            let kind = self.with(&base, derived, &own)?;
            let is_open = kind.derived.first() == Some(&Derived::Array(None));
            let size = self.size(&kind)?;
            let is_packed = own.is_packed;
            let (start, length) = match width {
                Some(width) => (
                    place.add_bits(width, size, name.is_some(), is_packed),
                    width,
                ),
                None => (
                    place.add(size.size * 8, size.align, own.align, is_packed),
                    size.size * 8,
                ),
            };
            if let Some(name) = name {
                let named = |inside: &str| match inside {
                    "" => name.text.clone(),
                    inside => format!("{}.{inside}", name.text),
                };
                layout.fields.push(FieldAt {
                    name: named(""),
                    at: name.at,
                    start,
                    length,
                    is_bits: width.is_some(),
                    is_inside: false,
                });
                if kind.has_body()
                    && !is_open
                    && let Ok(inside) = self.layout(&kind)
                {
                    layout
                        .fields
                        .extend(inside.fields.iter().map(|one| FieldAt {
                            name: named(&one.name),
                            start: start + one.start,
                            is_inside: true,
                            ..one.clone()
                        }));
                }
            }
            if !reader.take(",") {
                break;
            }
        }
        Ok(())
    }

    /// The `#pragma pack` that a structure gets.
    fn pack_at(&self, file: Spot, at: usize) -> Option<u64> {
        let bytes = self.known.text(file)?;
        let before = bytes.get(..at)?;
        if !before.windows(4).any(|part| part == b"pack") {
            return None;
        }
        let mut stack = Vec::new();
        let mut current = None;
        for line in before.split(|&byte| byte == b'\n') {
            let line = String::from_utf8_lossy(line).replace([' ', '\t', '\r'], "");
            let Some(given) = line
                .strip_prefix("#pragmapack(")
                .and_then(|rest| rest.split_once(')'))
            else {
                continue;
            };
            let mut parts = given.0.split(',').filter(|part| !part.is_empty());
            let mut next = parts.next();
            match next {
                Some("push") => {
                    stack.push(current);
                    next = parts.next();
                    if next.is_none() {
                        continue;
                    }
                }
                Some("pop") => {
                    current = stack.pop().flatten();
                    continue;
                }
                _ => {}
            }
            current = next.and_then(|size| size.parse().ok());
        }
        current
    }
}

/// Where the next field goes. In bits.
struct Placing {
    end: u64,
    /// The biggest field of a `union`.
    biggest: u64,
    /// The one of the structure, in bytes.
    align: u64,
    /// `packed` is 1.
    most: Option<u64>,
    is_union: bool,
}

impl Placing {
    /// Gives where a field of this length starts. `own` is the alignment that is written for it.
    fn add(&mut self, length: u64, align: u64, own: Option<u64>, is_packed: bool) -> u64 {
        let least = if is_packed { Some(1) } else { self.most };
        let align = least
            .map_or(align, |most| align.min(most))
            .max(own.unwrap_or(1))
            .max(1);
        self.align = self.align.max(align);
        let start = if self.is_union {
            0
        } else {
            self.end.next_multiple_of(align * 8)
        };
        self.end = start + length;
        self.biggest = self.biggest.max(self.end);
        start
    }

    /// The rules of GCC, except for the old compilers of Windows.
    fn add_bits(&mut self, width: u64, size: Size, has_name: bool, is_packed: bool) -> u64 {
        let unit = size.size * 8;
        let is_packed = is_packed || self.most == Some(1);
        let align = self.most.map_or(size.align, |most| size.align.min(most));
        let from = if self.is_union { 0 } else { self.end };
        if width == 0 {
            self.end = from.next_multiple_of(size.align * 8);
            return self.end;
        }
        // It is never on two units.
        let start = match !is_packed && unit > 0 && from % (align * 8) + width > unit {
            true => from.next_multiple_of(align * 8),
            false => from,
        };
        if has_name && !is_packed {
            self.align = self.align.max(align);
        }
        self.end = start + width;
        self.biggest = self.biggest.max(self.end);
        start
    }
}

/// Only the names, with their values.
pub(super) type Values = Vec<(String, Answer<i128>)>;

impl Measurer<'_, '_> {
    pub(crate) fn enum_values(&self, file: Spot, code: &[Piece]) -> Values {
        let mut found: Values = Vec::new();
        let mut next: Answer<i128> = Ok(0);
        let mut reader = Reader::new(code);
        while !reader.is_end() {
            if reader.take(",") {
                continue;
            }
            if reader.take(MAYBE) {
                next = Err(Why::Build);
                continue;
            }
            if !reader.is_word() {
                break;
            }
            let name = reader.text().to_owned();
            reader.at += 1;
            let mut marks = Marks::default();
            while self.mark(file, &mut reader, &mut marks).unwrap_or(false) {}
            if reader.take("=") {
                let start = reader.at;
                while !reader.is_end() && !matches!(reader.text(), "," | MAYBE) {
                    match reader.text() {
                        "(" | "{" | "[" if reader.inside().is_err() => return found,
                        "(" | "{" | "[" => {}
                        _ => reader.at += 1,
                    }
                }
                // It can use the ones before it, even if nothing else knows them.
                next = self.with_known(file, &found, &reader.code[start..reader.at]);
            }
            found.push((name, next));
            next = next.map(|value| value + 1);
        }
        found
    }

    pub(crate) fn enum_value(&self, file: Spot, place: Place) -> Answer<i128> {
        self.deeper(|| {
            let project = self.known.project_of(file);
            let declared = project.declared(place);
            let start = declared.start();
            let name = project.name(declared.name());
            let when = project.condition_at(file.file, start);
            let is_same = |at: usize| project.condition_at(file.file, at) == when;
            let of = |values: &HashMap<String, Answer<i128>>| {
                values.get(name).copied().unwrap_or(Err(Why::Unknown))
            };
            let known = self
                .enums
                .borrow()
                .iter()
                .find_map(|(other, inside, values)| {
                    let is_there =
                        *other == file && inside.contains(&start) && is_same(inside.start);
                    is_there.then(|| values.clone())
                });
            if let Some(values) = known {
                return of(&values);
            }
            let around = self.braces(file, start).ok_or(Why::Unknown)?;
            let inside = around.start + 1..around.end - 1;
            let code = self.code(file, inside.clone(), start)?;
            // The next names of this `enum` get the same answer, whatever was done before this one.
            let steps = self.steps.replace(0);
            let values = self.enum_values(file, &code);
            self.steps.set(steps);
            let values = Rc::new(values.into_iter().collect::<HashMap<_, _>>());
            // What is in an `#if` inside doesn't see the same values.
            if is_same(inside.start) {
                let mut all = self.enums.borrow_mut();
                all.push((file, inside, values.clone()));
            }
            of(&values)
        })
    }

    /// `const int a = 1;`
    pub(crate) fn first_value(&self, file: Spot, place: Place) -> Answer<i128> {
        self.deeper(|| {
            let project = self.known.project_of(file);
            let declared = project.declared(place);
            let code = self.code(file, declared.range(), declared.start())?;
            let name = project.name(declared.name());
            let at = code
                .iter()
                .position(|piece| piece.text == name && piece.at == Some(declared.start()));
            let at = at.ok_or(Why::Unknown)?;
            let is_constant = code[..at]
                .iter()
                .any(|piece| matches!(&*piece.text, "const" | "constexpr" | "__const"));
            let mut reader = Reader {
                code: &code,
                at: at + 1,
            };
            if !is_constant || declared.kind != Kind::Variable || !reader.take("=") {
                return Err(Why::Unknown);
            }
            let start = reader.at;
            while !reader.is_end() && !matches!(reader.text(), "," | ";") {
                match reader.text() {
                    "(" => {
                        reader.inside()?;
                    }
                    _ => reader.at += 1,
                }
            }
            let kind = self.typed(file, place)?;
            let value = self.constant(file, &code[start..reader.at])?;
            self.converted(kind, value)
        })
    }
}
