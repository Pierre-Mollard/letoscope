//! Replaces macros in a list of tokens.
//!
//! It works like a preprocessor, with these differences:
//!
//! - all the definitions of a macro are used,
//! - each token remembers where it comes from,
//! - a macro that is only a value or a type stays as it is written. Only its arguments change,
//!   to say how it uses them: `NAME(a)` becomes `NAME((a)0)` when `a` has to be a type.

use std::borrow::Cow;
use std::cell::{Cell, LazyCell, RefCell};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use super::definition::{Arguments, Definition};
use super::lookup::{Known, Lookup};
use super::shape::Shape;
use super::summary::{ARGUMENT, Alias, Effects, Role, Summary};
use super::text::{Item, Origin, Piece};
use crate::hash::{HashMap, NameHasher};
use crate::mark::Mark;
use crate::token::TokenKind;
use crate::uses::UseKind;

/// What becomes longer than this, in tokens, is left as it is written.
const MAX_LENGTH: usize = 30_000;
/// Macros inside macros.
const MAX_DEPTH: usize = 40;
/// The definitions that change the syntax, for one macro.
const MAX_SIDES: usize = 24;
/// The ways to read a macro inside others that have several definitions too: `FIELD(a, FIELD(b, FIELD(c, ...)))`. Each level
/// multiplies them.
const MAX_WAYS: usize = 1 << 12;
/// Inside macros that have more definitions than this, such as `TRACE_EVENT`, nothing more is opened: see [`Run::opens_stored`].
const MAX_OPENED: usize = 2;

pub(super) struct TooLong;

/// The name of a macro that can't be replaced, and the index of the next one in [`Run::hidden`].
type Hidden<'l> = (Cow<'l, [u8]>, u32);

/// The replacement of one macro of a file, or of all those in a definition.
pub(super) struct Run<'r, 'l> {
    lookup: &'r Lookup<'l>,
    moment: usize,
    /// The first one is empty.
    hidden: RefCell<Vec<Hidden<'l>>>,
    /// The index of each one in `hidden`: the same names are only there once, so that equal tokens can be compared.
    hidden_at: RefCell<HashMap<Hidden<'l>, u32>>,
    /// The name that each argument becomes, if it becomes one: see [`Self::name_from_macro`]. An argument is copied as it is written, so
    /// a deep macro asks it for the same one hundreds of times.
    names: RefCell<KnownArguments<'l, Option<Piece<'l>>>>,
    /// The arguments that each argument becomes, if there are several: see [`Self::list`].
    lists: RefCell<KnownArguments<'l, Option<Arguments<'l>>>>,
    /// The macros of the file that are not in the result, and how each one is used.
    replaced: RefCell<Vec<(usize, UseKind)>>,
    length: Cell<usize>,
    /// In a definition, the number of the parameter that takes all the remaining arguments.
    rest: Option<usize>,
    /// `{` follows the macro of the file: `STRUCT(a) { int b; };`
    pub has_content: bool,
    /// The macros that put an argument in a structure are opened: what they do with it is needed.
    pub opens_stored: bool,
    /// How many ways there are to read what is being replaced.
    ways: Cell<usize>,
    /// There was one, that wasn't opened.
    has_stored: Cell<bool>,
    /// How many arguments the last parameter has changes the result.
    needs_arguments: Cell<bool>,
}

/// The names that some arguments become, by the number of the argument. They are often used several
/// times, and macros that paste names are deep: searching each one again would take twice the
/// time at each level.
pub(super) type Names<'l> = RefCell<Vec<(usize, Option<Piece<'l>>)>>;

/// What some arguments become. There can be thousands of tokens in one: they are found without a copy.
struct KnownArguments<'l, T>(HashMap<u64, Vec<KnownArgument<'l, T>>>);

/// An argument, and what it becomes.
type KnownArgument<'l, T> = (Box<[Piece<'l>]>, T);

impl<T> Default for KnownArguments<'_, T> {
    fn default() -> Self {
        Self(HashMap::default())
    }
}

impl<'l, T: Clone> KnownArguments<'l, T> {
    /// Only some of the tokens are in it.
    fn hash(argument: &[Piece<'l>]) -> u64 {
        const MOST: usize = 16;
        let mut state = NameHasher::default();
        argument.len().hash(&mut state);
        let step = argument.len().div_ceil(MOST).max(1);
        for piece in argument.iter().step_by(step) {
            piece.text.hash(&mut state);
            piece.hidden.hash(&mut state);
        }
        state.finish()
    }

    fn get(&self, argument: &[Piece<'l>]) -> Option<T> {
        let same = self.0.get(&Self::hash(argument))?;
        let found = same.iter().find(|(known, _)| **known == *argument);
        found.map(|(_, known)| known.clone())
    }

    fn insert(&mut self, argument: &[Piece<'l>], becomes: T) {
        let same = self.0.entry(Self::hash(argument)).or_default();
        same.push((argument.into(), becomes));
    }
}

/// `NAME(a, b)`
pub(super) struct Call<'l> {
    known: Rc<Known<'l>>,
    arguments: Arguments<'l>,
    /// The definitions that accept these arguments.
    matching: Vec<usize>,
    /// The number of tokens after the name.
    length: usize,
}

/// What a macro does with its arguments, for all its definitions.
struct Meaning {
    /// Those that change the syntax. The other ones are together in `simple`.
    syntax: Vec<usize>,
    simple: Option<Simple>,
}

struct Simple {
    shape: Shape,
    /// One for each argument.
    roles: Vec<Role>,
    effects: Effects,
}

/// What replaces a macro.
enum Side<'l> {
    /// Other macros can be in it, or start in it.
    Pieces(Vec<Piece<'l>>),
    Items(Vec<Item<'l>>),
}

impl<'l> Run<'_, 'l> {
    pub fn new<'r>(lookup: &'r Lookup<'l>, moment: usize, rest: Option<usize>) -> Run<'r, 'l> {
        Run {
            lookup,
            moment,
            hidden: RefCell::new(vec![(Cow::Borrowed(&[][..]), 0)]),
            hidden_at: RefCell::default(),
            names: RefCell::default(),
            lists: RefCell::default(),
            replaced: RefCell::default(),
            length: Cell::new(0),
            rest,
            has_content: false,
            opens_stored: false,
            ways: Cell::new(1),
            has_stored: Cell::new(false),
            needs_arguments: Cell::new(false),
        }
    }

    /// The number of tokens that were read.
    pub fn length(&self) -> usize {
        self.length.get()
    }

    pub fn needs_arguments(&self) -> bool {
        self.needs_arguments.get()
    }

    pub fn has_stored(&self) -> bool {
        self.has_stored.get()
    }

    pub fn replaced(self) -> Vec<(usize, UseKind)> {
        self.replaced.into_inner()
    }

    /// Replaces all the macros of a list of tokens. `brackets` is the number of brackets that are
    /// open around it.
    pub fn pieces(
        &self,
        input: Vec<Piece<'l>>,
        brackets: isize,
        depth: usize,
    ) -> Result<Vec<Item<'l>>, TooLong> {
        self.first_pieces(input, brackets, depth, usize::MAX)
    }

    /// The same, but it can stop once there are more than `most` of them.
    fn first_pieces(
        &self,
        mut input: Vec<Piece<'l>>,
        mut brackets: isize,
        depth: usize,
        most: usize,
    ) -> Result<Vec<Item<'l>>, TooLong> {
        if depth > MAX_DEPTH {
            return Err(TooLong);
        }
        // The next one is at the end.
        input.reverse();
        let mut out: Vec<Item> = Vec::new();
        while out.len() <= most
            && let Some(piece) = input.pop()
        {
            self.length.set(self.length.get() + 1);
            if self.length.get() > MAX_LENGTH || input.len() > MAX_LENGTH {
                return Err(TooLong);
            }
            let is_field = matches!(
                out.last(),
                Some(Item::Piece(last)) if last.mark == Mark::Access
            );
            // Nothing from the file is in it, and it is only a value: only its brackets could change something, and it is
            // already inside others.
            let is_useless =
                || brackets > 0 && !piece.is_original() && !has_original_or_statement(&input);
            let known = self.known(&piece);
            let known = known.filter(|known| {
                let mut definitions = known.definitions.iter();
                // `#define END } }`
                let mut changes_brackets = || definitions.any(|(one, _)| one.changes_brackets());
                !is_field && (!is_useless() || changes_brackets())
            });
            let has_arguments = input.last().is_some_and(Piece::is_open);
            let mut sides = match known {
                Some(known)
                    if known.has_parameters() || (has_arguments && self.gives_macro(&known)) =>
                {
                    self.with_arguments(&piece, known, &mut input, depth)?
                }
                Some(known) => self.without_arguments(&piece, &known),
                None => Vec::new(),
            };
            match sides.len() {
                0 => {
                    if piece.kind == TokenKind::Symbol {
                        match &*piece.text {
                            b"(" | b"[" | b"{" => brackets += 1,
                            b")" | b"]" | b"}" => brackets -= 1,
                            _ => {}
                        }
                    }
                    out.push(Item::Piece(piece));
                }
                1 => match sides.remove(0) {
                    // What follows can belong to it: `NAME(a)` where `NAME` is another macro.
                    Side::Pieces(pieces) => input.extend(pieces.into_iter().rev()),
                    Side::Items(items) => out.extend(items),
                },
                _ => out.extend(self.choice(piece, sides, brackets, depth)?),
            }
        }
        Ok(out)
    }

    fn known(&self, piece: &Piece) -> Option<Rc<Known<'l>>> {
        if !piece.is_word() || piece.mark.is_keyword() || self.is_hidden(piece) {
            return None;
        }
        self.lookup.known(&piece.text, piece.context, self.moment)
    }

    fn is_hidden(&self, piece: &Piece) -> bool {
        let hidden = self.hidden.borrow();
        let mut at = piece.hidden;
        while at != 0 {
            let (name, next) = &hidden[at as usize];
            if **name == *piece.text {
                return true;
            }
            at = *next;
        }
        false
    }

    /// The macro is not replaced again in what comes from its own definition.
    fn hide(&self, piece: &Piece<'l>) -> u32 {
        let one = (piece.text.clone(), piece.hidden);
        let mut places = self.hidden_at.borrow_mut();
        *places.entry(one).or_insert_with_key(|one| {
            let mut hidden = self.hidden.borrow_mut();
            hidden.push(one.clone());
            hidden.len() as u32 - 1
        })
    }

    /// The macro `b` in `#define a b`.
    fn other_macro(&self, definition: &Definition) -> Option<Rc<Known<'l>>> {
        let name = definition.other_name()?;
        self.lookup.known(name, definition.context, self.moment)
    }

    pub fn substitute(
        &self,
        definition: &'l Definition,
        arguments: &Arguments<'l>,
        names: &Names<'l>,
        hidden: u32,
    ) -> Vec<Piece<'l>> {
        definition.substitute(arguments, hidden, |number| {
            if let Some((_, name)) = names.borrow().iter().find(|(known, _)| *known == number) {
                return name.clone();
            }
            let name = self.name_from_macro(&arguments[number]);
            names.borrow_mut().push((number, name.clone()));
            name
        })
    }

    /// The name that an argument becomes, when it is a macro that gives only a name. It has to be
    /// known when the name is a part of a longer one: `PREFIX##name`, `PASTE(PASTE(a, b), c)`.
    fn name_from_macro(&self, argument: &[Piece<'l>]) -> Option<Piece<'l>> {
        let (first, rest) = argument.split_first()?;
        let known = self.known(first)?;
        if rest.is_empty() {
            let [(definition, _)] = known.definitions[..] else {
                return None;
            };
            let name = definition.other_name();
            let name = name.filter(|_| definition.parameters.is_none() && !first.is_original())?;
            return Some(Piece {
                mark: Mark::of_word(name),
                text: name.into(),
                context: definition.context,
                hidden: self.hide(first),
                ..*first
            });
        }
        if !known.has_parameters()
            || !known
                .definitions
                .iter()
                .all(|(definition, _)| definition.can_be_name())
        {
            return None;
        }
        if let Some(name) = self.names.borrow().get(argument) {
            return name;
        }
        // With two of them, it isn't a name any more.
        let items = self.first_pieces(argument.to_vec(), 0, MAX_DEPTH / 2, 1);
        let name = match items.as_deref() {
            Ok([Item::Piece(name)]) if name.is_word() || name.kind == TokenKind::Number => {
                Some(name.clone())
            }
            _ => None,
        };
        let mut names = self.names.borrow_mut();
        names.insert(argument, name.clone());
        name
    }

    fn is_replaced(&self, piece: &Piece, kind: UseKind) {
        if let Origin::Original(index) = piece.origin {
            self.replaced.borrow_mut().push((index as usize, kind));
        }
    }

    fn choice(
        &self,
        piece: Piece<'l>,
        sides: Vec<Side<'l>>,
        brackets: isize,
        depth: usize,
    ) -> Result<Vec<Item<'l>>, TooLong> {
        let mut choice: Vec<Vec<Item>> = Vec::new();
        let ways = self.ways.get();
        let more = ways.saturating_mul(sides.len());
        if more > MAX_WAYS {
            return Err(TooLong);
        }
        self.ways.set(more);
        for side in sides {
            let items = match side {
                Side::Pieces(pieces) => self.pieces(pieces, brackets, depth + 1)?,
                Side::Items(items) => items,
            };
            if !choice.iter().any(|known| is_same(known, &items)) {
                choice.push(items);
            }
        }
        self.ways.set(ways);
        Ok(if choice.len() == 1 {
            choice.remove(0)
        } else {
            vec![Item::Choice(piece.text, choice)]
        })
    }

    /// A macro without parentheses. Nothing when it stays as it is written.
    fn without_arguments(&self, piece: &Piece<'l>, known: &Known<'l>) -> Vec<Side<'l>> {
        let shapes = known.definitions.iter().map(|(_, summary)| summary.shape);
        let is_attribute = shapes
            .clone()
            .all(|shape| matches!(shape, Shape::Nothing | Shape::Attribute));
        if is_attribute {
            self.is_replaced(piece, UseKind::Macro);
            let summaries = known.definitions.iter().map(|(_, summary)| &**summary);
            let (mut items, content) = effects(&Effects::all(summaries), &Vec::new());
            if piece.is_original() || !content.is_empty() {
                items.extend(attribute(content));
            }
            return vec![Side::Items(items)];
        }
        let has_syntax = shapes.clone().any(|shape| shape == Shape::Syntax);
        // The type itself: the code around it is then easier to read.
        let is_type = !piece.is_original() && shapes.clone().all(|shape| shape == Shape::Type);
        let count = match () {
            _ if has_syntax => known.definitions.len(),
            _ if is_type => 1,
            _ => 0,
        };
        if count == 0 || count > MAX_SIDES {
            return Vec::new();
        }
        self.is_replaced(piece, UseKind::Macro);
        let hidden = self.hide(piece);
        let definitions = known.definitions.iter().take(count);
        definitions
            .map(|(definition, _)| {
                Side::Pieces(self.substitute(definition, &Vec::new(), &Names::default(), hidden))
            })
            .collect()
    }

    /// A macro with parentheses. Its arguments are removed from the input. Nothing when it stays
    /// as it is written.
    fn with_arguments(
        &self,
        piece: &Piece<'l>,
        known: Rc<Known<'l>>,
        input: &mut Vec<Piece<'l>>,
        depth: usize,
    ) -> Result<Vec<Side<'l>>, TooLong> {
        self.open_argument(piece, input);
        let Some(call) = self.call(known, input, depth)? else {
            // `UNPACK x`, where the argument `x` can be `(a, b)`, or `NAME(x)`, where it can be a
            // macro that gives several arguments.
            let is_argument = |piece: &Piece| piece.text.starts_with(ARGUMENT.as_bytes());
            let is_alone =
                |argument: &Vec<Piece>| matches!(&argument[..], [piece] if is_argument(piece));
            if input.last().is_some_and(is_argument)
                || arguments(input).is_some_and(|(found, _)| found.iter().any(is_alone))
            {
                self.needs_arguments.set(true);
            }
            return Ok(Vec::new());
        };
        let meaning = self.meaning(&call);
        if meaning.syntax.len() > MAX_SIDES {
            return Ok(Vec::new());
        }
        // The arguments are only needed as they are written after `#define a b`.
        let start = input.len() - call.length;
        let is_name = |&at: &usize| call.known.definitions[at].0.parameters.is_none();
        let written = if meaning.syntax.iter().any(is_name) {
            input.split_off(start)
        } else {
            input.truncate(start);
            Vec::new()
        };
        let mut sides = Vec::new();
        if !meaning.syntax.is_empty() {
            self.is_replaced(piece, UseKind::Call);
        }
        let hidden = self.hide(piece);
        let names = Names::default();
        for at in meaning.syntax {
            let definition = call.known.definitions[at].0;
            sides.push(Side::Pieces(match definition.fit(&call.arguments) {
                Some(Cow::Borrowed(arguments)) => {
                    self.substitute(definition, arguments, &names, hidden)
                }
                // They are grouped in another way.
                Some(Cow::Owned(arguments)) => {
                    self.substitute(definition, &arguments, &Names::default(), hidden)
                }
                // `#define a b`: it is `b` that has the arguments.
                None => {
                    let mut pieces =
                        self.substitute(definition, &Vec::new(), &Names::default(), hidden);
                    pieces.extend(written.iter().rev().cloned());
                    pieces
                }
            }));
        }
        if let Some(simple) = &meaning.simple {
            let items = self.compact(piece, &call.arguments, simple, depth)?;
            sides.push(Side::Items(items));
        }
        Ok(sides)
    }

    /// `UNPACK x`, where the argument `x` is `PAIR(a, b)`, a macro that gives `(a, b)`. In C, it
    /// is replaced before it takes the place of `x`.
    fn open_argument(&self, piece: &Piece<'l>, input: &mut Vec<Piece<'l>>) {
        let next = input.last().filter(|_| !piece.is_original());
        let Some(known) = next.and_then(|next| self.known(next)) else {
            return;
        };
        let [(definition, _)] = known.definitions[..] else {
            return;
        };
        let Some((found, length)) = arguments(&input[..input.len() - 1]) else {
            return;
        };
        let Some(found) = definition.fit(&found) else {
            return;
        };
        let name = &input[input.len() - 1];
        let hidden = self.hide(name);
        let pieces = self.substitute(definition, &found, &Names::default(), hidden);
        if pieces.first().is_some_and(Piece::is_open) {
            self.is_replaced(name, UseKind::Call);
            input.truncate(input.len() - 1 - length);
            input.extend(pieces.into_iter().rev());
        }
    }

    /// The arguments at the end of the input, which is in reverse order. `None` when no
    /// definition accepts them.
    pub fn call(
        &self,
        known: Rc<Known<'l>>,
        input: &[Piece<'l>],
        depth: usize,
    ) -> Result<Option<Call<'l>>, TooLong> {
        let Some((mut arguments, length)) = arguments(input) else {
            return Ok(None);
        };
        let mut matching = self.matching(&known, &arguments);
        if matching.is_empty()
            && let Some(more) = self.more_arguments(&arguments, depth)?
        {
            matching = self.matching(&known, &more);
            arguments = more;
        }
        if let Some(more) = self.open_lists(&known, &matching, &arguments) {
            matching = self.matching(&known, &more);
            arguments = more;
        }
        if let Some(rest) = self.rest {
            let is_rest = |piece: &Piece| piece.origin == Origin::Original(rest as u32);
            for (number, argument) in arguments.iter().enumerate() {
                if !outside_parentheses(argument).any(is_rest) {
                    continue;
                }
                let is_kept = |&at: &usize| {
                    let definition = known.definitions[at].0;
                    match definition.parameters {
                        Some(count) => definition.is_variadic && number + 1 >= count,
                        None => true,
                    }
                };
                if matching.is_empty() || !matching.iter().all(is_kept) {
                    self.needs_arguments.set(true);
                }
            }
        }
        let call = Call {
            known,
            arguments,
            matching,
            length,
        };
        Ok((!call.matching.is_empty()).then_some(call))
    }

    /// The definitions that accept some arguments.
    fn matching(&self, known: &Known<'l>, arguments: &Arguments<'l>) -> Vec<usize> {
        let count = arguments.len();
        let is_empty = count == 1 && arguments[0].is_empty();
        let accepts = |at: &usize| {
            let definition = known.definitions[*at].0;
            match definition.parameters {
                None => true,
                Some(0) => is_empty,
                Some(expected) if definition.is_variadic => count + 1 >= expected,
                Some(expected) => count == expected,
            }
        };
        let matching: Vec<_> = (0..known.definitions.len()).filter(accepts).collect();
        let has_parameters = matching
            .iter()
            .any(|&at| known.definitions[at].0.parameters.is_some());
        // Only `#define a b`: it says nothing about the arguments, unless `b` is a macro.
        if has_parameters || self.gives_macro(known) {
            matching
        } else {
            Vec::new()
        }
    }

    /// `#define a b`, where `b` takes arguments.
    fn gives_macro(&self, known: &Known<'l>) -> bool {
        let mut definitions = known.definitions.iter();
        definitions.any(|(definition, _)| {
            let other = self.other_macro(definition);
            other.is_some_and(|other| other.has_parameters())
        })
    }

    /// `NAME(ARGUMENTS)`, where `ARGUMENTS` is a macro that contains commas.
    fn more_arguments(
        &self,
        arguments: &Arguments<'l>,
        depth: usize,
    ) -> Result<Option<Arguments<'l>>, TooLong> {
        let has_macro = arguments
            .iter()
            .any(|argument| outside_parentheses(argument).any(|piece| self.known(piece).is_some()));
        if !has_macro {
            return Ok(None);
        }
        let mut all = vec![Piece::symbol("(")];
        for (number, argument) in arguments.iter().enumerate() {
            if number > 0 {
                all.push(Piece::symbol(","));
            }
            for item in self.pieces(argument.clone(), 1, depth + 1)? {
                let Item::Piece(piece) = item else {
                    return Ok(None);
                };
                all.push(piece);
            }
        }
        all.push(Piece::symbol(")"));
        all.reverse();
        Ok(self::arguments(&all).map(|(arguments, _)| arguments))
    }

    /// `EACH(f, LIST)`, where `LIST` is a macro that gives `a, b`. C replaces it before `EACH` takes its arguments, so there are
    /// three of them, and not two. It only matters for `...`: elsewhere, the number would be wrong. `None` when nothing changes.
    fn open_lists(
        &self,
        known: &Known<'l>,
        matching: &[usize],
        arguments: &Arguments<'l>,
    ) -> Option<Arguments<'l>> {
        // The first argument that goes in `...`, for all the definitions.
        let mut first = 0;
        for &at in matching {
            let definition = known.definitions[at].0;
            let last = definition.parameters?.checked_sub(1)?;
            if !definition.is_variadic || definition.pastes_last() {
                return None;
            }
            first = first.max(last);
        }
        let lists = arguments.iter().skip(first).map(|one| self.list(one));
        let lists: Vec<_> = lists.collect();
        if lists.iter().all(Option::is_none) {
            return None;
        }
        let mut all = arguments[..first].to_vec();
        for (argument, list) in arguments[first..].iter().zip(lists) {
            match list {
                Some(list) => all.extend(list),
                None => all.push(argument.clone()),
            }
        }
        Some(all)
    }

    /// The arguments that an argument becomes, when it is only a macro that gives several ones.
    fn list(&self, argument: &[Piece<'l>]) -> Option<Arguments<'l>> {
        let (name, rest) = argument.split_first()?;
        // With a guess, a name that is only there to be a part of a longer one could be cut: `COLOR(RED)`.
        let known = self.known(name).filter(|known| !known.is_guess)?;
        let [(definition, _)] = known.definitions[..] else {
            return None;
        };
        if let Some(list) = self.lists.borrow().get(argument) {
            return list;
        }
        let list = self.find_list(name, definition, rest);
        let mut lists = self.lists.borrow_mut();
        lists.insert(argument, list.clone());
        list
    }

    fn find_list(
        &self,
        name: &Piece<'l>,
        definition: &'l Definition,
        rest: &[Piece<'l>],
    ) -> Option<Arguments<'l>> {
        let found = if rest.is_empty() {
            definition.parameters.is_none().then(Vec::new)?
        } else {
            let input: Vec<_> = rest.iter().rev().cloned().collect();
            let (found, length) = arguments(&input)?;
            let found = (length == input.len()).then(|| definition.fit(&found))??;
            found.into_owned()
        };
        let hidden = self.hide(name);
        let mut pieces = self.substitute(definition, &found, &Names::default(), hidden);
        if !has_list(&pieces) {
            // Not inside brackets: a comma can come from a macro where nothing is from the file.
            let items = self.pieces(pieces, 0, MAX_DEPTH / 2).ok()?;
            let items = items.into_iter().map(|item| match item {
                Item::Piece(piece) => Some(piece),
                Item::Choice(..) => None,
            });
            pieces = items.collect::<Option<_>>()?;
            if !has_list(&pieces) {
                return None;
            }
        }
        let kind = if rest.is_empty() {
            UseKind::Macro
        } else {
            UseKind::Call
        };
        self.is_replaced(name, kind);
        pieces.insert(0, Piece::symbol("("));
        pieces.push(Piece::symbol(")"));
        pieces.reverse();
        arguments(&pieces).map(|(list, _)| list)
    }

    fn meaning(&self, call: &Call<'l>) -> Meaning {
        let is_file_macro = call.arguments.iter().flatten().any(Piece::is_original);
        let has_statements = LazyCell::new(|| {
            let mut arguments = call.arguments.iter();
            arguments.any(|argument| has_statement(argument))
        });
        let mut syntax = Vec::new();
        let mut simple: Vec<(usize, &Summary)> = Vec::new();
        let mut is_function = call.known.is_function;
        for &at in &call.matching {
            let (definition, summary) = &call.known.definitions[at];
            if definition.parameters.is_none() {
                // `#define a b`
                let other = self.other_macro(definition);
                if summary.shape == Shape::Syntax || other.is_some() {
                    syntax.push(at);
                } else {
                    is_function = true;
                }
            } else if summary.shape == Shape::Syntax
                || *has_statements
                || (self.has_content && is_file_macro && summary.shape == Shape::Type)
                || self.calls_macro(&call.arguments, summary)
            {
                syntax.push(at);
            } else {
                self.has_stored
                    .set(self.has_stored.get() || summary.stores_argument);
                simple.push((at, summary));
            }
        }
        // One of them is enough: the others usually store it at the same place, or do nothing. All of them together could make the code
        // around impossible to read.
        if self.opens_stored
            && self.ways.get() <= MAX_OPENED
            && has_small_name(&call.arguments)
            && let Some((at, _)) = simple.iter().find(|(_, summary)| summary.stores_argument)
        {
            return Meaning {
                syntax: vec![*at],
                simple: None,
            };
        }
        let mut shape = if is_function {
            Shape::Value
        } else {
            Shape::Nothing
        };
        for (_, summary) in &simple {
            if shape == Shape::Nothing {
                shape = summary.shape;
            } else if summary.shape != Shape::Nothing && summary.shape != shape {
                // It is a type here and a value there: each one has to be read alone.
                syntax.extend(simple.iter().map(|(at, _)| at));
                syntax.sort();
                return Meaning {
                    syntax,
                    simple: None,
                };
            }
        }
        if simple.is_empty() && !is_function {
            return Meaning {
                syntax,
                simple: None,
            };
        }
        let from_function = if is_function || call.known.can_miss_uses() {
            Role::Value
        } else {
            Role::Nothing
        };
        let role = |number: usize| {
            let roles = simple.iter().map(|(_, summary)| summary.role(number));
            roles.max().unwrap_or(from_function).max(from_function)
        };
        Meaning {
            syntax,
            simple: Some(Simple {
                shape,
                roles: (0..call.arguments.len()).map(role).collect(),
                effects: Effects::all(simple.iter().map(|&(_, summary)| summary)),
            }),
        }
    }

    /// `CALL(NAME, a)`, where `NAME` is itself a macro.
    fn calls_macro(&self, arguments: &Arguments<'l>, summary: &Summary) -> bool {
        arguments.iter().enumerate().any(|(number, argument)| {
            summary.role(number) == Role::Call
                && lone_name(argument)
                    .and_then(|name| self.known(name))
                    .is_some_and(|known| known.has_parameters())
        })
    }

    /// Whether the macro can be read as it is written: like a call of a function.
    pub fn is_plain(&self, call: &Call<'l>) -> bool {
        let meaning = self.meaning(call);
        let Some(simple) = meaning.simple else {
            return false;
        };
        let mut arguments = call.arguments.iter().zip(&simple.roles);
        meaning.syntax.is_empty()
            && matches!(simple.shape, Shape::Nothing | Shape::Value)
            && !arguments.any(|(argument, role)| is_marked(argument, *role))
    }

    /// The macro as it is written, with its arguments marked.
    fn compact(
        &self,
        name: &Piece<'l>,
        arguments: &Arguments<'l>,
        simple: &Simple,
        depth: usize,
    ) -> Result<Vec<Item<'l>>, TooLong> {
        let symbol = |text| Item::Piece(Piece::symbol(text));
        let mut inside = Vec::new();
        for (number, argument) in arguments.iter().enumerate() {
            if number > 0 {
                inside.push(symbol(","));
            }
            let role = simple.roles[number];
            // Nothing in it comes from the file: it was read where it is written.
            if !argument.iter().any(Piece::is_original) {
                inside.push(number_item());
                continue;
            }
            self.argument(argument, role, depth, &mut inside)?;
        }
        let mut out = Vec::new();
        if simple.shape == Shape::Attribute {
            self.is_replaced(name, UseKind::Call);
            let (storage, mut content) = effects(&simple.effects, arguments);
            out.extend(storage);
            // An attribute that contains values.
            content.extend([Item::Piece(Piece::word("aligned")), symbol("(")]);
            content.extend(inside);
            content.push(symbol(")"));
            out.extend(attribute(content));
            return Ok(out);
        }
        if simple.shape == Shape::Type {
            out.extend([Item::Piece(Piece::word("typeof")), symbol("(")]);
        }
        out.extend([Item::Piece(name.clone()), symbol("(")]);
        out.extend(inside);
        out.push(symbol(")"));
        if simple.shape == Shape::Type {
            out.push(symbol(")"));
        }
        Ok(out)
    }

    /// Writes an argument in a way that says how it is used.
    fn argument(
        &self,
        argument: &[Piece<'l>],
        role: Role,
        depth: usize,
        out: &mut Vec<Item<'l>>,
    ) -> Result<(), TooLong> {
        let symbol = |text| Item::Piece(Piece::symbol(text));
        let word = |text| Item::Piece(Piece::word(text));
        let is_marked = is_marked(argument, role);
        let field = lone_name(argument).filter(|_| role == Role::Field);
        if role == Role::Nothing || field.is_some() {
            let mut number = number_item();
            // The name of a field is read, even if it says nothing: it is not a variable.
            if let (Item::Piece(number), Some(field)) = (&mut number, field) {
                number.origin = field.origin;
            }
            out.push(number);
            return Ok(());
        }
        let is_name = lone_name(argument).is_some();
        let (before, after) = match role {
            _ if !is_marked => (vec![], vec![]),
            Role::Nothing | Role::Value => (vec![], vec![]),
            Role::Field | Role::FieldCall => {
                let before = vec![symbol("("), number_item(), symbol(")"), symbol("->")];
                let after = match role {
                    Role::FieldCall => vec![symbol("("), symbol(")")],
                    _ => vec![],
                };
                (before, after)
            }
            Role::ValueOrType => (vec![word("sizeof"), symbol("(")], vec![symbol(")")]),
            Role::Type => (vec![symbol("(")], vec![symbol(")"), number_item()]),
            Role::Struct | Role::Union | Role::Enum => {
                let tag = match role {
                    Role::Struct => "struct",
                    Role::Union => "union",
                    _ => "enum",
                };
                (
                    vec![symbol("("), word(tag)],
                    vec![symbol("*"), symbol(")"), number_item()],
                )
            }
            Role::PointerCall => (
                vec![symbol("("), symbol("*")],
                vec![symbol(")"), symbol("("), symbol(")")],
            ),
            // `(*a)()`
            Role::Call if !is_name && !argument.first().is_some_and(Piece::is_word) => (
                vec![symbol("(")],
                vec![symbol(")"), symbol("("), symbol(")")],
            ),
            Role::Call => (vec![], vec![symbol("("), symbol(")")]),
        };
        out.extend(before);
        out.extend(self.pieces(argument.to_vec(), 1, depth + 1)?);
        out.extend(after);
        Ok(())
    }
}

/// Whether a name of the file is there, and not only numbers and constants: a table has thousands of them.
fn has_small_name(arguments: &Arguments) -> bool {
    arguments.iter().flatten().any(|piece| {
        let is_name = piece.is_word() && piece.is_original() && !piece.mark.is_keyword();
        is_name && piece.text.iter().any(u8::is_ascii_lowercase)
    })
}

/// The name, when it is the whole argument.
fn lone_name<'p, 'l>(argument: &'p [Piece<'l>]) -> Option<&'p Piece<'l>> {
    match argument {
        [name] if name.is_word() && !name.mark.is_keyword() => Some(name),
        _ => None,
    }
}

/// Whether the argument would be read in another way without its role.
fn is_marked(argument: &[Piece], role: Role) -> bool {
    let is_after_field_access = argument
        .iter()
        .rev()
        .nth(1)
        .is_some_and(|before| before.mark == Mark::Access);
    let is_pointed = matches!(argument, [star, name] if star.is_symbol("*") && lone_name(std::slice::from_ref(name)).is_some());
    match role {
        Role::Value => false,
        Role::Nothing | Role::Field | Role::FieldCall => argument.iter().any(Piece::is_word),
        // `a->b` or `*a`, when it is called.
        Role::Call if is_after_field_access || is_pointed => true,
        _ => lone_name(argument).is_some(),
    }
}

/// The arguments at the end of an input in reverse order, and the number of tokens they take.
fn arguments<'t>(input: &[Piece<'t>]) -> Option<(Arguments<'t>, usize)> {
    if !input.last()?.is_open() {
        return None;
    }
    let mut arguments = vec![Vec::new()];
    let mut depth = 0usize;
    for (at, piece) in input.iter().rev().enumerate() {
        if piece.is_open() {
            depth += 1;
            if depth == 1 {
                continue;
            }
        } else if piece.is_close() {
            depth -= 1;
            if depth == 0 {
                return Some((arguments, at + 1));
            }
        } else if piece.mark == Mark::Comma && depth == 1 {
            arguments.push(Vec::new());
            continue;
        }
        let last = arguments.len() - 1;
        arguments[last].push(piece.clone());
    }
    None
}

/// Whether the parentheses that follow a name, if any, contain something from the file, or a statement: `NAME((a = 1;))` can't be
/// read as it is written. A macro can also give them: `NAME PAIR(a, b)`. The input is in reverse order.
fn has_original_or_statement(input: &[Piece]) -> bool {
    let mut depth = 0usize;
    let is_macro = input.last().is_some_and(Piece::is_word);
    for piece in input.iter().rev().skip(usize::from(is_macro)) {
        if piece.is_open() {
            depth += 1;
        } else if piece.is_close() {
            depth = depth.saturating_sub(1);
        } else if depth > 0 && (piece.is_original() || piece.mark == Mark::Semicolon) {
            return true;
        }
        if depth == 0 {
            return false;
        }
    }
    false
}

/// Whether there is a comma outside all the brackets. Those of `{ .a = 1, .b = 2 }` also separate arguments in C, but it is
/// one thing for whoever wrote it, and the macros that only copy it do the same with it.
fn has_list(pieces: &[Piece]) -> bool {
    let mut depth = 0usize;
    pieces.iter().any(|piece| {
        match piece.mark {
            Mark::Open(_) => depth += 1,
            Mark::Close(_) => depth = depth.saturating_sub(1),
            _ => {}
        }
        depth == 0 && piece.mark == Mark::Comma
    })
}

fn outside_parentheses<'p, 'l>(
    pieces: &'p [Piece<'l>],
) -> impl Iterator<Item = &'p Piece<'l>> + use<'p, 'l> {
    let mut depth = 0usize;
    pieces.iter().filter(move |piece| {
        if piece.is_open() {
            depth += 1;
        } else if piece.is_close() {
            depth = depth.saturating_sub(1);
        }
        depth == 0
    })
}

/// Whether an argument contains a statement or a declaration: `NAME(int a = 1; f(a);)`.
fn has_statement(argument: &[Piece]) -> bool {
    // For each open bracket, whether it can contain statements that are only a value: `({ })`.
    let mut open: Vec<bool> = Vec::new();
    let mut is_after_round = false;
    for piece in argument {
        if piece.kind != TokenKind::Symbol {
            is_after_round = false;
            continue;
        }
        match &*piece.text {
            b"{" => open.push(is_after_round || open.last() == Some(&true)),
            b"(" | b"[" => open.push(open.last() == Some(&true)),
            b")" | b"]" | b"}" => _ = open.pop(),
            b";" if open.last() != Some(&true) => return true,
            _ => {}
        }
        is_after_round = piece.is_open();
    }
    false
}

fn is_same(one: &[Item], other: &[Item]) -> bool {
    one.len() == other.len()
        && one.iter().zip(other).all(|pair| match pair {
            (Item::Piece(one), Item::Piece(other)) => {
                one.text == other.text && one.origin == other.origin
            }
            _ => false,
        })
}

fn number_item<'l>() -> Item<'l> {
    Item::Piece(Piece::new(TokenKind::Number, "0"))
}

fn owned_word<'l>(word: &[u8]) -> Item<'l> {
    Item::Piece(Piece {
        mark: Mark::of_word(word),
        text: word.to_vec().into(),
        ..Piece::word("")
    })
}

/// `__attribute__((content))`
fn attribute<'l>(content: Vec<Item<'l>>) -> Vec<Item<'l>> {
    let symbol = |text| Item::Piece(Piece::symbol(text));
    let mut out = vec![
        Item::Piece(Piece::word("__attribute__")),
        symbol("("),
        symbol("("),
    ];
    out.extend(content);
    out.extend([symbol(")"), symbol(")")]);
    out
}

/// What has to be written so that the effects of an attribute are read: the words such as
/// `static`, then the start of the content of `__attribute__((...))`.
fn effects<'l>(effects: &Effects, arguments: &Arguments<'l>) -> (Vec<Item<'l>>, Vec<Item<'l>>) {
    let storage = effects.storage.iter().map(|word| owned_word(word));
    let symbol = |text| Item::Piece(Piece::symbol(text));
    let mut content = Vec::new();
    if effects.is_weak {
        content.extend([Item::Piece(Piece::word("weak")), symbol(",")]);
    }
    let name = match &effects.alias {
        Some(Alias::Name(name)) => vec![owned_word(name)],
        Some(Alias::Parameter(number)) => {
            let argument = arguments.get(*number).into_iter().flatten();
            argument.cloned().map(Item::Piece).collect()
        }
        None => Vec::new(),
    };
    if !name.is_empty() {
        content.extend([Item::Piece(Piece::word("alias")), symbol("(")]);
        content.extend(name);
        content.extend([symbol(")"), symbol(",")]);
    }
    (storage.collect(), content)
}
