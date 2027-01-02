//! Questions about the tokens that follow a place, taking the first side of each `#if`.

use std::ops::Deref;

use super::UseKind;
use super::state::{Kind, State};
use super::walker::{Walker, Word};
use crate::code::{Bracket, Shape};
use crate::declaration::DeclarationKind;
use crate::declaration::flow::Place;
use crate::mark::Mark;
use crate::token::TokenKind;

/// Expressions are looked at this far, in tokens.
const FAR: usize = 100;

/// What the parentheses that open an expression contain.
pub(super) struct Inside {
    pub kind: Kind,
    /// The index of a name, when the parentheses decide what it is.
    pub decided: Option<(usize, UseKind)>,
    /// `(NAME)(a)`: a type only if another place says so.
    pub can_be_type: Option<usize>,
}

/// The next tokens. There are few of them, and this question is asked for most names: they are not
/// worth a vector.
#[derive(Default)]
struct Next {
    indexes: [usize; MAX_NEXT],
    length: usize,
}

const MAX_NEXT: usize = 20;

impl Deref for Next {
    type Target = [usize];

    fn deref(&self) -> &[usize] {
        &self.indexes[..self.length]
    }
}

impl<'a> Walker<'_, 'a> {
    /// The tokens after a place.
    pub fn after(&self, place: Place) -> impl Iterator<Item = usize> {
        self.flow.first_path(place.after())
    }

    pub fn next(&self, place: Place) -> Option<usize> {
        self.after(place).next()
    }

    pub fn next_is(&self, place: Place, symbols: &[&str]) -> bool {
        self.next(place)
            .is_some_and(|next| self.code.is_in(next, symbols))
    }

    pub fn is_open_round(&self, index: usize) -> bool {
        self.code.bracket(index) == Some(Bracket::Open(Shape::Round))
    }

    /// A name, not a keyword.
    fn is_name(&self, index: usize) -> bool {
        self.code.is_word(index) && self.word(index) == Word::Name
    }

    pub fn is_star(&self, index: usize) -> bool {
        self.code.mark(index) == Mark::Star
    }

    /// The tokens after a place, without the attributes.
    fn without_attributes(&self, place: Place, length: usize) -> Next {
        let mut kept = Next::default();
        let mut depth = 0;
        let mut after_attribute = false;
        // The last token that is kept is a `[`, just before.
        let mut after_square = false;
        for index in self.after(place).take(FAR) {
            let bracket = self.code.bracket(index);
            let is_square = depth == 0 && bracket == Some(Bracket::Open(Shape::Square));
            if after_square && is_square {
                // `[[attribute]]`
                kept.length -= 1;
                depth = 2;
                after_square = false;
                continue;
            }
            after_square = is_square;
            if depth > 0 || (after_attribute && self.is_open_round(index)) {
                match bracket {
                    Some(Bracket::Open(_)) => depth += 1,
                    Some(Bracket::Close(_)) => depth -= 1,
                    None => {}
                }
                after_attribute = false;
                continue;
            }
            after_attribute = false;
            if self.code.is_word(index) {
                match self.word(index) {
                    Word::Attribute | Word::AlignAs => {
                        after_attribute = true;
                        continue;
                    }
                    Word::LoneAttribute => continue,
                    _ => {}
                }
            }
            kept.indexes[kept.length] = index;
            kept.length += 1;
            if kept.length == length {
                break;
            }
        }
        kept
    }

    /// A word that never follows a value: what is before it is an attribute, even when it is the
    /// parameter of a macro.
    fn starts_type(&self, index: usize) -> bool {
        self.code.is_word(index)
            && matches!(self.word(index), Word::Type | Word::Tag | Word::Storage)
    }

    /// Whether a name at the start of a statement starts a declaration: `foo_t a`, `foo_t *a`.
    pub fn starts_declaration(&self, state: &State, place: Place, word: usize) -> bool {
        let mut next = self.without_attributes(place, 12).to_vec();
        let Some(&first) = next.first() else {
            return false;
        };
        // `foo_t (*const a)(int);`
        let mut is_after_star = false;
        next.retain(|&index| {
            let is_qualifier = self.code.is_word(index) && self.word(index) == Word::Qualifier;
            let is_kept = !(is_after_star && is_qualifier);
            is_after_star = self.is_star(index) || !is_kept;
            is_kept
        });
        if let Some(local) = self.local(state, &self.code.text(word)) {
            // Two names never follow each other in a value: this one is not really a variable.
            let is_before_name = self.is_name(first)
                && !self.code.is_macro_like(first)
                && !self.is_on_another_line(word, first);
            return local.is_type() || is_before_name || self.starts_type(first);
        }
        if self.code.is_word(first) {
            return match self.word(first) {
                Word::Name => {
                    !(self.code.is_macro_like(word) && self.is_on_another_line(word, first))
                }
                Word::Statement | Word::SizeOf | Word::Value | Word::Assert => false,
                _ => true,
            };
        }
        if self.is_star(first) {
            let mut rest = next[1..].iter().copied().skip_while(|&index| {
                self.is_star(index)
                    || (self.code.is_word(index) && self.word(index) == Word::Qualifier)
            });
            let name = rest.next();
            if name.is_some_and(|open| self.is_open_round(open)) {
                let rest: Vec<_> = rest.collect();
                let is = |index: usize, text| self.code.is(index, text);
                return match rest[..] {
                    // `foo_t *(*a)(int);`
                    [star, name, close, call, ..] if self.is_star(star) => {
                        self.is_name(name) && is(close, ")") && self.is_open_round(call)
                    }
                    // `foo_t *(a[SIZE]);`
                    [name, open, ref size @ ..] if self.is_name(name) && is(open, "[") => {
                        let mut after = size.iter().skip_while(|&&index| !is(index, "]"));
                        after.next();
                        after.next().is_some_and(|&close| is(close, ")"))
                            && after
                                .next()
                                .is_some_and(|&end| self.code.is_in(end, &[";", "="]))
                    }
                    _ => false,
                };
            }
            let Some(name) = name.filter(|&name| self.is_name(name)) else {
                return false;
            };
            return match rest.next() {
                Some(after) if self.code.is_word(after) => true,
                Some(after) => {
                    // `a * b;` alone would be useless as a multiplication.
                    self.code.is_in(after, &[";", "=", ",", "[", ")", "("])
                        && self
                            .local(state, &self.code.text(name))
                            .is_none_or(|local| !local.is_type())
                }
                None => false,
            };
        }
        // `foo_t (*a)(int);`
        if let [open, star, name, close, call, ..] = next[..] {
            return self.is_open_round(open)
                && self.is_star(star)
                && self.is_name(name)
                && self.code.is(close, ")")
                && (self.is_open_round(call) || self.code.is(call, "["))
                && !self.code.is_upper(word);
        }
        false
    }

    /// Whether a name at the start of an argument is a type: `foo_t *`, `foo_t a`.
    pub fn starts_argument(&self, state: &State, place: Place, word: usize) -> bool {
        let next = self.without_attributes(place, 12);
        let Some(&first) = next.first() else {
            return false;
        };
        if self.starts_type(first) {
            return true;
        }
        if let Some(local) = self.local(state, &self.code.text(word)) {
            return local.is_type();
        }
        if self.code.is_word(first) {
            return match self.word(first) {
                Word::Name => !self.code.is_upper(word) && !self.code.is_upper(first),
                Word::Qualifier => true,
                _ => false,
            };
        }
        if !self.is_star(first) {
            return self.is_certain_type(state, word) && self.code.is_in(first, &[",", ")"]);
        }
        if self.is_known_type(state, word) {
            return true;
        }
        let mut rest = next.iter().skip_while(|&&index| {
            self.is_star(index) || (self.code.is_word(index) && self.word(index) == Word::Qualifier)
        });
        rest.next()
            .is_some_and(|&index| self.code.is_in(index, &[",", ")"]))
    }

    /// Whether a name in a declaration is what it declares, and not a macro before it.
    pub fn is_declared_name(&self, state: &State, place: Place, word: usize) -> bool {
        match self.without_attributes(place, 1).first() {
            Some(&next) if self.code.is_word(next) => {
                match self.word(next) {
                    Word::Name => self.code.is_macro_like(next),
                    // `foo_t *RESTRICT const a`
                    Word::Qualifier => false,
                    _ => true,
                }
            }
            Some(&next) if self.is_open_round(next) => {
                let is_attribute = self.is_attribute_call(place, word)
                    || (self.code.is_reserved(word) && self.is_declarator(state, place));
                !self.code.is_upper(word) && !is_attribute
            }
            // `struct { COMMON_FIELDS }`
            Some(&next) if self.code.bracket(next) == Some(Bracket::Close(Shape::Curly)) => {
                !self.code.is_macro_like(word)
            }
            Some(&next) => !self.is_star(next),
            None => true,
        }
    }

    /// `__aligned(4)` in `int __aligned(4) a;`
    fn is_attribute_call(&self, place: Place, word: usize) -> bool {
        let mut depth = 0;
        let mut after = self.after(place).take(FAR).skip_while(|&index| {
            match self.code.bracket(index) {
                Some(Bracket::Open(_)) => depth += 1,
                Some(Bracket::Close(_)) => depth -= 1,
                None => {}
            }
            depth > 0
        });
        // The last closing bracket.
        after.next();
        self.code.is_reserved(word)
            && after.next().is_some_and(|next| {
                self.is_star(next) || (self.is_name(next) && !self.code.is_macro_like(next))
            })
    }

    /// Whether a function is defined inside another one: its code follows the parentheses that
    /// open at a place.
    pub fn has_inner_code(&self, place: Place) -> bool {
        let next = self.after_parentheses(place, 0);
        next.is_some_and(|next| self.code.bracket(next) == Some(Bracket::Open(Shape::Curly)))
    }

    /// Whether the types of the arguments are after the parentheses that contain a place:
    /// `int f(a) int a; { }`.
    pub fn has_old_arguments(&self, place: Place) -> bool {
        let next = self.after_parentheses(place, 1);
        next.is_some_and(|next| self.code.is_word(next))
    }

    /// What follows some parentheses. `depth` is how many of them are already open.
    fn after_parentheses(&self, place: Place, mut depth: i32) -> Option<usize> {
        let mut after = self.after(place).take(FAR).skip_while(|&index| {
            match self.code.bracket(index) {
                Some(Bracket::Open(_)) => depth += 1,
                Some(Bracket::Close(_)) => depth -= 1,
                None => {}
            }
            depth > 0
        });
        // The last closing bracket.
        after.next();
        after.next()
    }

    /// Whether the name of a declaration is in the parentheses that follow a place:
    /// `(*a)`, `(MACRO *a)(int)`, `(a)`.
    pub fn is_declarator(&self, state: &State, place: Place) -> bool {
        let mut next: Vec<_> = self.after(place).take(12).collect();
        let [open, first, ..] = next[..] else {
            return false;
        };
        if !self.is_open_round(open) {
            return false;
        }
        // `int (__attribute__((const)) *a)(int)`
        if self.code.is_word(first) && self.word(first) == Word::Attribute {
            next = self.without_attributes(place, 12).to_vec();
        }
        let [_, first, ..] = next[..] else {
            return false;
        };
        if self.is_star(first) || self.declared(first).is_some() {
            return true;
        }
        // `foo_t (f)(int)`, as an argument.
        if let [_, name, close, call, ..] = next[..]
            && matches!(state.kind(), Kind::Parameters { .. })
            && self.is_name(name)
            && self.code.is(close, ")")
            && self.is_open_round(call)
        {
            return true;
        }
        let is_macro = |index: &&usize| self.is_name(**index) && self.code.is_macro_like(**index);
        let macros = next[1..].iter().take_while(is_macro).count();
        let mut rest = next[1 + macros..].iter().copied();
        rest.next().is_some_and(|star| self.is_star(star))
            && rest.next().is_some_and(|name| self.is_name(name))
            && rest.next().is_some_and(|close| self.code.is(close, ")"))
            && rest.next().is_some_and(|call| self.is_open_round(call))
    }

    /// The name, when it is alone between the parentheses that open at a place.
    pub fn lone_name(&self, place: Place) -> Option<usize> {
        let mut after = self.after(place);
        let name = after.next().filter(|&name| self.is_name(name))?;
        after
            .next()
            .is_some_and(|close| self.code.is(close, ")"))
            .then_some(name)
    }

    fn is_on_another_line(&self, first: usize, second: usize) -> bool {
        let line = |index: usize| {
            let start = self.code.tokens[index].start();
            self.code.source.position(start).line
        };
        line(first) != line(second)
    }

    /// Whether a word before the end of the type is this type: otherwise it is a macro.
    /// In `static noinline foo_t *f(void)`, only `foo_t` is one.
    pub fn is_type(&self, state: &State, place: Place, word: usize) -> bool {
        if self.is_known_type(state, word) {
            return true;
        }
        let mut others = Vec::new();
        let mut has_star = false;
        let after = self.without_attributes(place, 12);
        for (at, &index) in after.iter().enumerate() {
            if !self.code.is_word(index) {
                // `foo_t *a`, `foo_t (*a)(int)`
                let is_inside =
                    |&inside: &usize| self.is_star(inside) || self.declared(inside).is_some();
                has_star = self.is_star(index)
                    || (self.is_open_round(index) && after.get(at + 1).is_some_and(is_inside));
                break;
            }
            match self.word(index) {
                Word::Type | Word::Tag | Word::TypeOf | Word::Storage => return false,
                Word::Name => match self.declared(index) {
                    Some(DeclarationKind::MacroUse) => return false,
                    Some(_) => {
                        has_star = true;
                        break;
                    }
                    None => others.push(index),
                },
                _ => {}
            }
        }
        let has_name = !matches!(state.kind(), Kind::Cast | Kind::SizeOf | Kind::TypeOf);
        if !has_star && has_name {
            // The last one is the name, maybe before some macros.
            while others.len() > 1 && self.code.is_macro_like(others[others.len() - 1]) {
                others.pop();
            }
            others.pop();
        }
        // In `(__force __wsum)`, the type is the last one.
        if !has_name && !has_star && !others.is_empty() && self.code.is_reserved(word) {
            return false;
        }
        // In `static __pure __u32 f(void)`, only one of them is clearly a type.
        if others.iter().any(|&other| self.is_known_type(state, other)) {
            return false;
        }
        others.iter().all(|&other| self.code.is_macro_like(other))
    }

    pub fn is_known_type(&self, state: &State, word: usize) -> bool {
        self.code.text(word).ends_with(b"_t") || self.is_certain_type(state, word)
    }

    /// The same, without `foo_t`: a function can have such a name too.
    fn is_certain_type(&self, state: &State, word: usize) -> bool {
        let text = self.code.text(word);
        self.code.is_sized_type(word)
            || self.typedefs.contains(&*text)
            || self
                .local(state, &text)
                .is_some_and(|local| local.is_type())
    }

    /// Whether `struct` is followed by a content, and the name between them.
    pub fn definition(&self, place: Place) -> Option<Option<usize>> {
        let mut words = Vec::new();
        for &index in self.without_attributes(place, MAX_NEXT).iter() {
            if self.code.is_word(index) || self.code.is(index, ":") {
                words.push(index);
            } else if self.code.bracket(index) == Some(Bracket::Open(Shape::Curly)) {
                let before = words.split(|&index| self.code.is(index, ":")).next();
                let before = before.unwrap_or_default();
                let is_name = |index: &&usize| !self.code.is_macro_like(**index);
                return Some(before.iter().find(is_name).or(before.last()).copied());
            } else {
                return None;
            }
        }
        None
    }

    /// Whether the name at a place is called after some indexes, `f[i](a)`, or after the
    /// parentheses around it.
    pub fn is_called_later(&self, state: &State, place: Place) -> bool {
        let mut depth = 0;
        for index in self.after(place).take(FAR) {
            match self.code.bracket(index) {
                Some(Bracket::Open(Shape::Round)) if depth == 0 => return true,
                Some(Bracket::Open(Shape::Square)) => depth += 1,
                Some(Bracket::Close(Shape::Square)) if depth > 0 => depth -= 1,
                Some(Bracket::Close(Shape::Round)) if depth == 0 => {
                    return state.kind() == Kind::Group { is_called: true };
                }
                _ if depth > 0 => {}
                _ => return false,
            }
        }
        false
    }

    /// Looks at the parentheses that open at a place, where a value is expected.
    pub fn parentheses(&self, state: &State, place: Place) -> Inside {
        let mut depth = 0;
        let mut inside = Vec::new();
        let mut after = None;
        for index in self.after(place).take(FAR) {
            if after == Some(()) {
                return self.parentheses_of(state, &inside, Some(index));
            }
            match self.code.bracket(index) {
                Some(Bracket::Open(_)) => depth += 1,
                Some(Bracket::Close(_)) if depth == 0 => {
                    after = Some(());
                    continue;
                }
                Some(Bracket::Close(_)) => depth -= 1,
                None => {}
            }
            inside.push(index);
        }
        self.parentheses_of(state, &inside, None)
    }

    /// `a ? f : g`, but not `f[a ? 1 : 2]`.
    fn is_choice(&self, inside: &[usize]) -> bool {
        let mut depth = 0;
        inside.iter().any(|&index| {
            match self.code.bracket(index) {
                Some(Bracket::Open(_)) => depth += 1,
                Some(Bracket::Close(_)) => depth -= 1,
                None => {}
            }
            depth == 0 && self.code.is(index, "?")
        })
    }

    /// Whether a name is used after a place, and not only as an attribute: `} __packed;`.
    pub fn is_used_later(&self, place: Place, name: usize) -> bool {
        let text = self.code.text(name);
        let mut previous = None;
        self.after(place).take(1000).any(|index| {
            let before = previous.replace(index);
            self.code.is_word(index)
                && self.code.text(index) == text
                && before.is_some_and(|before| !self.code.is(before, "}"))
        })
    }

    fn parentheses_of(&self, state: &State, inside: &[usize], after: Option<usize>) -> Inside {
        // `(*f)(a)`, `(*(f))(a)`, but not `(a + b)(c)`
        let is_called = after.is_some_and(|after| {
            self.is_open_round(after)
                || (self.code.is(after, ")") && state.kind() == Kind::Group { is_called: true })
        }) && !inside.iter().any(|&index| self.code.is(index, "+"))
            && !self.is_choice(inside)
            // `((foo_t)f)(a)`
            && !matches!(*inside, [.., close, name]
                if self.code.is(close, ")") && self.is_name(name));
        let group = Inside {
            kind: Kind::Group { is_called },
            decided: None,
            can_be_type: None,
        };
        let cast = Inside {
            kind: Kind::Cast,
            decided: None,
            can_be_type: None,
        };
        let Some(&first) = inside.first().filter(|&&first| self.code.is_word(first)) else {
            return group;
        };
        match self.word(first) {
            Word::Type | Word::Qualifier | Word::Tag | Word::TypeOf => return cast,
            // C23: `(static int[]){ 1, 2 }`
            Word::Storage if after.is_some_and(|after| self.code.is_in(after, &["{", "<%"])) => {
                return cast;
            }
            Word::Name => {}
            // `(__attribute__((a)) foo_t)b`: nothing else can start like this.
            Word::Attribute if self.code.is_in(first, &["__attribute__", "__attribute"]) => {
                return cast;
            }
            _ => return group,
        }
        let local = self.local(state, &self.code.text(first));
        if local.is_some_and(|local| !local.is_type()) {
            return group;
        }
        if let [_, .., last] = *inside {
            // `(foo_t *)`, `(foo_t (*)(int))`
            let is_pointer = self.is_star(last)
                || (self.code.is_word(last) && self.word(last) == Word::Qualifier);
            let is_function = inside.get(1).is_some_and(|&open| self.is_open_round(open))
                && inside.get(2).is_some_and(|&star| self.is_star(star))
                && inside.get(3).is_some_and(|&close| self.code.is(close, ")"));
            // `(__force foo_t)`: two names never follow each other in a value.
            let are_words = inside.iter().all(|&index| self.code.is_word(index));
            // `(foo_t[]){ a, b }`
            let is_array = self.code.is(inside[1], "[")
                && after.is_some_and(|after| self.code.is_in(after, &["{", "<%"]));
            // `(foo_t *[]){ &a }`
            let is_list = after.is_some_and(|after| self.code.is_in(after, &["{", "<%"]))
                && inside
                    .iter()
                    .position(|&index| self.code.is(index, "["))
                    .is_some_and(|open| {
                        let mut words = inside[..open].iter();
                        words.all(|&index| self.code.is_word(index) || self.is_star(index))
                    });
            return if is_pointer || is_function || are_words || is_array || is_list {
                cast
            } else {
                group
            };
        }
        // `(foo_t)a`, or only `(a)`.
        let Some(after) = after else {
            return group;
        };
        let starts_value = match self.code.tokens[after].kind {
            TokenKind::Word => !matches!(self.word(after), Word::Statement),
            TokenKind::Number | TokenKind::String | TokenKind::Character => true,
            _ => self.code.is_in(after, &["{", "<%", "~", "!"]),
        };
        if starts_value || (local.is_some() || self.is_known_type(state, first)) {
            return cast;
        }
        let is_unclear = self.code.is_in(after, &["(", "-", "+", "*", "&"])
            && !self.functions.contains(&*self.code.text(first));
        let is_upper = self.code.is_upper(first);
        Inside {
            decided: (is_unclear && !is_upper).then_some((first, UseKind::ValueOrType)),
            can_be_type: (is_unclear && is_upper).then_some(first),
            ..group
        }
    }
}
