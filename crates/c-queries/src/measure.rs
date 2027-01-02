//! The size of a type, the place of each field, and the value of a constant.
//!
//! The types are read without their macros, from where each one is written. What isn't known gives no answer: a wrong size is
//! worse than none. It depends on the processor, so each answer is for one [`Target`].

mod target;
mod types;
mod value;

pub(crate) use target::{INT, Number, Target, Word};

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use c_linker::types::Spot;
use c_linker::{Kind, Place};
use c_parser::{Condition, Source, TokenKind, UseKind};

use crate::expand::{Expander, Piece, is_given, pieces};
use crate::known::Known;
use crate::late::is_late;
use crate::text::Text;
pub(crate) use types::{
    Base, Derived, Marks, Reader, Signature, Takes, Type, TypedSignature, as_parameter, parts,
};
pub(crate) use value::{letter, strength, text_size, wrapped};

/// Why there is no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    Unknown,
    /// The `#if`s of the project decide it, and no build is selected.
    Build,
}

pub type Answer<T> = Result<T, Why>;

/// In bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub size: u64,
    pub align: u64,
}

/// Where a field is in its structure.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FieldAt {
    /// `a.b` for the field of a structure that has no name.
    pub name: String,
    /// The offset of its name in the file.
    pub at: Option<usize>,
    /// From the start of the structure, in bits.
    pub start: u64,
    /// In bits.
    pub length: u64,
    pub is_bits: bool,
    /// It is in another field of this list.
    pub is_inside: bool,
}

/// How a structure is in memory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    /// `None` when some of its fields are not known: only the first ones are then in the list.
    pub size: Option<Size>,
    pub fields: Vec<FieldAt>,
    pub is_union: bool,
    pub why: Option<Why>,
}

/// What replaces the code that is only there in some builds.
const MAYBE: &str = "#?";

/// More steps than this are not done: the user is waiting.
const MOST_STEPS: usize = 60_000;
const DEEPEST: usize = 40;

/// Some code without its macros.
type Unfolded = Rc<[Piece]>;

/// What a name can be.
pub(crate) type Places = Rc<[(Spot, Place)]>;

type ValuesByName = Rc<HashMap<String, Answer<i128>>>;

/// What was already found.
pub(crate) type Kept<K, V> = RefCell<HashMap<K, V>>;

pub(crate) struct Measurer<'k, 'p> {
    known: &'k Known<'p>,
    pub(crate) target: Target,
    expanders: RefCell<HashMap<Spot, Rc<Expander<'k, 'p>>>>,
    /// The code of each place, without its macros.
    codes: Kept<(Spot, usize, usize), Answer<Unfolded>>,
    layouts: RefCell<HashMap<(Spot, usize), Rc<Layout>>>,
    names: Kept<(Spot, String, UseKind), Answer<Places>>,
    /// The `enum`s whose values are known, by what is between their braces.
    enums: RefCell<Vec<(Spot, Range<usize>, ValuesByName)>>,
    locals: Vec<(String, Type)>,
    depth: Cell<usize>,
    steps: Cell<usize>,
}

impl<'k, 'p> Measurer<'k, 'p> {
    pub fn new(known: &'k Known<'p>, target: Target) -> Self {
        Self {
            known,
            target,
            expanders: RefCell::default(),
            codes: RefCell::default(),
            layouts: RefCell::default(),
            names: RefCell::default(),
            enums: RefCell::default(),
            locals: Vec::new(),
            depth: Cell::new(0),
            steps: Cell::new(0),
        }
    }

    /// The same for another processor: what was read stays.
    pub fn for_target(&mut self, target: Target) {
        self.target = target;
        self.expanders.borrow_mut().clear();
        self.codes.borrow_mut().clear();
        self.layouts.borrow_mut().clear();
        self.enums.borrow_mut().clear();
        self.locals.clear();
        self.steps.set(0);
    }

    /// The local names that the next expressions can use.
    pub fn set_local(&mut self, name: &str, file: Spot, declaration: &[u8]) {
        if let Ok(kind) = self.of_declaration(file, declaration, name) {
            self.locals.push((name.to_owned(), kind));
        }
    }

    /// Counts the work, and stops when there is too much of it.
    fn step(&self) -> Answer<()> {
        let steps = self.steps.get() + 1;
        self.steps.set(steps);
        if steps > MOST_STEPS || self.depth.get() > DEEPEST || is_late() {
            return Err(Why::Unknown);
        }
        Ok(())
    }

    /// Does something one level deeper: a type can contain itself.
    fn deeper<T>(&self, answer: impl FnOnce() -> Answer<T>) -> Answer<T> {
        self.step()?;
        self.depth.set(self.depth.get() + 1);
        let found = answer();
        self.depth.set(self.depth.get() - 1);
        found
    }

    /// Another question starts: it can have as many steps as the first one.
    pub fn start_again(&self) {
        self.steps.set(0);
        self.depth.set(0);
    }

    pub(crate) fn expander(&self, file: Spot) -> Rc<Expander<'k, 'p>> {
        let mut all = self.expanders.borrow_mut();
        let new = || Rc::new(Expander::for_target(self.known, file, self.target));
        all.entry(file).or_insert_with(new).clone()
    }

    /// The code of a range, without its macros nor its `#if`s. What depends on the build is [`MAYBE`]. `asked` is an offset
    /// that is there.
    fn code(&self, file: Spot, range: Range<usize>, asked: usize) -> Answer<Unfolded> {
        let key = (file, range.start, asked);
        if let Some(known) = self.codes.borrow().get(&key) {
            return known.clone();
        }
        let found = self.read(file, range, asked);
        self.codes.borrow_mut().insert(key, found.clone());
        found
    }

    fn read(&self, file: Spot, range: Range<usize>, asked: usize) -> Answer<Unfolded> {
        let bytes = self.known.text(file).ok_or(Why::Unknown)?;
        let text = bytes.get(range.clone()).ok_or(Why::Unknown)?;
        let project = self.known.project_of(file);
        let source = Source::new(text);
        let own = [range.start, asked].map(|at| project.condition_at(file.file, at));
        let mut is_there = Some(true);
        let mut is_start = true;
        let mut is_directive = false;
        let mut is_changed = false;
        let mut is_included = false;
        let mut kept = vec![b' '; text.len()];
        let mut maybe = Vec::new();
        for token in source.tokens() {
            match token.kind {
                TokenKind::Newline => {
                    is_changed |= is_directive;
                    is_directive = false;
                    is_start = true;
                    continue;
                }
                kind if !kind.is_significant() => continue,
                _ => {}
            }
            is_directive |= is_start && text[token.start()] == b'#';
            is_start = false;
            if is_directive {
                // The other file can give anything.
                is_included |= text[token.start()..token.end()].starts_with(b"include");
                continue;
            }
            if std::mem::take(&mut is_changed) {
                let at = range.start + token.start();
                let when = project.condition_at(file.file, at);
                is_there = if own.contains(&when) {
                    Some(true)
                } else {
                    self.is_there(file, when, at)
                };
                if is_there.is_none() {
                    maybe.push(token.start());
                }
            }
            if std::mem::take(&mut is_included) && is_there == Some(true) {
                maybe.push(token.start());
            }
            if is_there == Some(true) {
                kept[token.start()..token.end()].copy_from_slice(&text[token.start()..token.end()]);
            }
        }
        let mut all = pieces(&kept);
        for piece in &mut all {
            piece.at = piece.at.map(|at| at + range.start);
        }
        for at in maybe.into_iter().rev() {
            let at = range.start + at;
            let place = all.partition_point(|piece| piece.at.is_some_and(|other| other < at));
            all.insert(place, Piece::mark(MAYBE));
        }
        let found = self.expander(file).replaced(all).ok_or(Why::Unknown)?;
        Ok(found.into())
    }

    fn is_there(&self, file: Spot, when: &Condition, at: usize) -> Option<bool> {
        if !file.is_system {
            let selected = |selected: &c_linker::Selected| selected.is_true_at(file.file, at);
            if let Some(known) = self.known.code.in_build(selected).flatten() {
                return Some(known);
            }
        }
        self.target.value(when, file.is_system)
    }

    /// What a name can be, from what a file sees.
    pub(crate) fn find(&self, file: Spot, name: &str, kind: UseKind) -> Answer<Places> {
        let key = (file, name.to_owned(), kind);
        if let Some(known) = self.names.borrow().get(&key) {
            return known.clone();
        }
        let found = self.look_for(file, name, kind);
        self.names.borrow_mut().insert(key, found.clone());
        found
    }

    fn look_for(&self, file: Spot, name: &str, kind: UseKind) -> Answer<Places> {
        let is_right = |found: Kind| match kind {
            UseKind::Type => found == Kind::Typedef,
            UseKind::Struct => found == Kind::Struct,
            UseKind::Union => found == Kind::Union,
            UseKind::Enum => found == Kind::Enum,
            _ => matches!(found, Kind::EnumValue | Kind::Variable),
        };
        let project = self.known.project_of(file);
        let expander = self.expander(file);
        let links = project
            .find_name(name)
            .map(|id| expander.view().links_to(id, kind));
        let links = links.map(|links| {
            let selected = |selected: &c_linker::Selected| selected.links(&links);
            match self
                .known
                .code
                .in_build(selected)
                .filter(|_| !file.is_system)
            {
                Some(links) => links,
                None => links,
            }
        });
        let list = links.iter().flat_map(|links| &links.list);
        let mut own: Vec<Place> = list
            .filter(|link| is_right(project.declared(link.place).kind))
            .filter(|link| {
                !file.is_system || self.target.value(&link.condition, true) != Some(false)
            })
            .map(|link| link.place)
            .collect();
        let is_seen = |place: &Place| is_given(expander.view(), place.file);
        if own.iter().any(is_seen) {
            own.retain(is_seen);
        } else if !own.is_empty() {
            return Err(Why::Unknown);
        }
        let own: Vec<_> = own
            .into_iter()
            .map(|place| {
                let is_system = file.is_system;
                (
                    Spot {
                        is_system,
                        file: place.file,
                    },
                    place,
                )
            })
            .collect();
        if !own.is_empty() || file.is_system {
            return Ok(own.into());
        }
        let found = self.known.in_system(file, name, kind, is_right);
        let found = found.places.into_iter().map(|(place, _)| {
            let file = Spot {
                is_system: true,
                file: place.file,
            };
            (file, place)
        });
        Ok(found.collect())
    }

    /// The offset where the code of a declaration ends: the `;` is not in the range of all of them.
    fn range_of(&self, file: Spot, place: Place) -> Range<usize> {
        self.known.project_of(file).declared(place).range()
    }

    /// The structure that contains a place of a file, with all that is around it.
    pub fn layout_around(&self, file: Spot, at: usize) -> Option<Rc<Layout>> {
        let project = self.known.project_of(file);
        let around = project.places(file.file).filter(|&place| {
            let declared = project.declared(place);
            let is_right = matches!(
                declared.kind,
                Kind::Struct | Kind::Union | Kind::Typedef | Kind::Variable
            );
            is_right && declared.range().contains(&at)
        });
        let around = around.max_by_key(|&place| project.declared(place).range().len())?;
        let code = self.code(file, self.range_of(file, around), at).ok()?;
        let (kind, _) = self.base(file, &code).ok()?;
        self.layout(&kind).ok()
    }

    /// The size of what a place declares, and its layout when it is a structure that is written there.
    pub fn of_place(&self, file: Spot, place: Place) -> (Answer<Size>, Option<Rc<Layout>>) {
        let project = self.known.project_of(file);
        let declared = project.declared(place);
        let range = declared.range();
        let kind = match declared.kind {
            Kind::Struct | Kind::Union | Kind::Enum => self
                .code(file, range, declared.start())
                .and_then(|code| Ok(self.base(file, &code)?.0)),
            Kind::Typedef | Kind::Variable => self.typed(file, place),
            _ => Err(Why::Unknown),
        };
        let kind = match kind {
            Ok(kind) => kind,
            Err(why) => return (Err(why), None),
        };
        let layout = kind.has_body().then(|| self.layout(&kind).ok()).flatten();
        (self.size(&kind), layout)
    }

    /// The size of what a statement or a parameter declares.
    pub fn of_text(&self, file: Spot, declaration: &[u8], name: &str) -> Answer<Size> {
        self.size(&self.of_declaration(file, declaration, name)?)
    }

    /// The value of some code, such as `sizeof(a) * 2`.
    pub fn value(&self, file: Spot, code: &[u8]) -> Answer<i128> {
        let code = self
            .expander(file)
            .replaced(pieces(code))
            .ok_or(Why::Unknown)?;
        self.constant(file, &code)
    }

    /// The value of a constant: `BLUE`, or a `const` variable.
    pub fn value_of(&self, file: Spot, place: Place) -> Answer<i128> {
        let declared = self.known.project_of(file).declared(place);
        match declared.kind {
            Kind::EnumValue => self.enum_value(file, place),
            Kind::Variable => self.first_value(file, place),
            _ => Err(Why::Unknown),
        }
    }

    /// The braces around the value of an `enum`.
    fn braces(&self, file: Spot, at: usize) -> Option<Range<usize>> {
        let bytes = self.known.text(file)?;
        Text::new(self.known.path(file), &bytes).braces_around(at)
    }
}

/// What is known of a thing on a processor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Measured {
    /// 32 or 64, when it isn't the same for both. `None` for the processor of the selected build.
    pub bits: Option<u8>,
    pub value: Option<i128>,
    pub size: Option<Size>,
    /// What depends on the `#if`s of the project: `size`, or `value` for a constant.
    pub depends_on_build: Option<&'static str>,
    /// Where a field is in its structure.
    pub field: Option<FieldAt>,
    /// The bits that nothing uses after it.
    pub hole: u64,
    /// How a structure is made.
    pub layout: Option<Layout>,
}

/// Asks the same for each processor. Only one answer when they agree.
pub(crate) fn measured(known: &Known, ask: impl Fn(&mut Measurer) -> Measured) -> Vec<Measured> {
    let targets = Target::all(known.code.build.map(|build| &**build));
    let mut measurer = Measurer::new(known, targets[0]);
    let mut found: Vec<Measured> = Vec::new();
    for &target in &targets {
        measurer.for_target(target);
        let one = ask(&mut measurer);
        if !found.contains(&one) {
            found.push(one);
        }
    }
    if found.len() > 1 {
        for (one, target) in found.iter_mut().zip(&targets) {
            one.bits = Some(target.bits);
        }
    }
    found.retain(|one| {
        *one != Measured {
            bits: one.bits,
            ..Measured::default()
        }
    });
    found
}

impl Measured {
    pub(crate) fn of_size(size: Answer<Size>) -> Self {
        Self {
            size: size.ok(),
            depends_on_build: (size == Err(Why::Build)).then_some("size"),
            ..Self::default()
        }
    }
}

impl Layout {
    /// The field whose name is at this offset of the file.
    pub fn at(&self, at: usize) -> Option<&FieldAt> {
        self.fields.iter().find(|field| field.at == Some(at))
    }

    /// How many bits nothing uses after a field, or at the end.
    pub fn hole_after(&self, field: &FieldAt) -> u64 {
        if self.is_union || field.is_inside {
            return 0;
        }
        let end = field.start + field.length;
        let others = self.fields.iter().filter(|other| !other.is_inside);
        let mut next = others.filter(|other| other.start >= end && !std::ptr::eq(*other, field));
        let next = next.next().map(|next| next.start);
        // With an array that has no size, nothing is lost.
        let next = next.or(self.size.map(|size| size.size * 8));
        next.map_or(0, |next| next.saturating_sub(end))
    }
}
