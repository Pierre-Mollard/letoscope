//! Reads one declarator: in `int *a, b[3];`, there are two, `*a` and `b[3]`.
//!
//! The type in front of the first one is read here too, because nothing says where it stops.

use super::classify::Classifier;
use super::node::Node;
use crate::code::Code;
use crate::mark::Mark;
use crate::token::TokenKind;

/// The numbers are indexes of tokens.
pub(super) enum Declarator {
    Function {
        name: usize,
        /// The number of nodes up to the end of the arguments.
        end: usize,
    },
    Variable(usize),
    Macro(usize),
    Nothing,
    NotUnderstood,
}

/// What is true for all the names of a declaration.
pub(super) struct Specifiers {
    pub is_typedef: bool,
    pub is_static: bool,
    pub is_extern: bool,
    /// The declaration ends with the code of a function.
    pub has_code: bool,
    /// `f(a) int a; { }`
    pub has_old_arguments: bool,
}

/// What was read before the name.
#[derive(Default)]
struct Before {
    /// Something can only be a type, such as `int`, `struct a` or a star.
    has_type: bool,
    is_typedef: bool,
    /// `static`, `extern`, `inline`...
    has_storage: bool,
    /// `const`, `volatile`...
    has_qualifier: bool,
    /// After `struct { ... }`, nothing else has to be declared.
    is_complete: bool,
    first_star: Option<usize>,
    /// The words that can be a type, a macro or the name, as indexes of tokens.
    words: Vec<usize>,
    /// The index of the node of the first one.
    words_start: usize,
}

impl Specifiers {
    pub fn read(code: Code, nodes: &[Node], has_code: bool, has_old_arguments: bool) -> Self {
        let has = |word| {
            nodes
                .iter()
                .take_while(|node| matches!(node, Node::Word(_) | Node::Braces(..)))
                .any(|node| matches!(node, Node::Word(index) if code.is(*index, word)))
        };
        Self {
            is_typedef: has("typedef"),
            is_static: has("static"),
            is_extern: has("extern"),
            has_code,
            has_old_arguments,
        }
    }
}

impl Before {
    fn found_type(&mut self) {
        self.has_type = true;
        self.words.clear();
    }
}

impl Classifier<'_, '_> {
    /// Gives also the index of the node where the declarator starts, after the type.
    pub(super) fn declarator(
        &self,
        nodes: &[Node],
        is_first: bool,
        specifiers: &Specifiers,
        has_value: bool,
    ) -> (Declarator, usize) {
        let code = self.code;
        let mut before = Before {
            // For `b` in `int a, b;`, the type comes before the first name.
            has_type: !is_first,
            is_typedef: specifiers.is_typedef,
            ..Before::default()
        };
        let mut at = 0;
        while at < nodes.len() {
            let is_called = nodes.get(at + 1).is_some_and(Node::is_round);
            match &nodes[at] {
                Node::Word(word) if code.mark(*word) == Mark::Storage => before.has_storage = true,
                // `typeof(a) b`, `_Atomic(int) b`
                Node::Word(word)
                    if code.mark(*word) == Mark::TypeOf
                        || (is_called && code.is(*word, "_Atomic")) =>
                {
                    at += 1;
                    before.found_type();
                }
                Node::Word(word) if code.mark(*word) == Mark::Qualifier => {
                    before.has_qualifier = true;
                }
                Node::Word(word) if code.mark(*word) == Mark::Type => before.found_type(),
                Node::Word(word) if code.mark(*word) == Mark::Tag => {
                    let head = self.type_head(nodes, at);
                    at = head.end - 1;
                    before.is_complete = head.body.is_some() && !specifiers.is_typedef;
                    before.found_type();
                }
                Node::Word(word) => {
                    if before.words.is_empty() {
                        before.words_start = at;
                    }
                    before.words.push(*word);
                }
                star if code.node_is_star(star) => {
                    before.first_star.get_or_insert(at);
                    before.found_type();
                }
                // `extern "C" int f();`
                Node::Other(index)
                    if before.has_storage && code.tokens[*index].kind == TokenKind::String => {}
                Node::Other(_) | Node::Braces(..) => return (Declarator::NotUnderstood, at),
                Node::Square(..) => break,
                Node::Round(_, inside, _) => {
                    if self.is_middle_attribute(&before, inside, &nodes[at + 1..]) {
                        before.words.pop();
                    } else {
                        return self.with_parentheses(nodes, at, inside, &before, specifiers);
                    }
                }
            }
            at += 1;
        }
        self.without_parentheses(nodes, at, &before, has_value)
    }

    /// `__printf(1, 2)` in `static __printf(1, 2) int f(...)`.
    fn is_middle_attribute(&self, before: &Before, inside: &[Node], after: &[Node]) -> bool {
        // `typedef TYPE(int) name;`
        if let ([macro_name], [Node::Word(_)]) = (&before.words[..], after)
            && before.is_typedef
            && !before.has_type
        {
            return self.code.is_upper(*macro_name);
        }
        let is_number = |node: &Node| {
            matches!(node, Node::Other(index)
                if self.code.tokens[*index].kind == TokenKind::Number)
        };
        // `printflike(1, 2) f(...)`: no parameter is a number.
        let has_number = inside.iter().any(is_number)
            && matches!(after, [Node::Word(_), Node::Round(_, arguments, _), ..]
                if self.are_arguments(arguments));
        before
            .words
            .last()
            .is_some_and(|&word| has_number || self.code.is_macro_like(word))
            && !self.looks_like_arguments(inside)
            && match after.first() {
                Some(Node::Word(word)) if !self.code.is_macro_like(*word) => after
                    .iter()
                    .any(|node| matches!(node, Node::Round(..) | Node::Square(..))),
                // `int __attribute(1) (*name)(int)`
                Some(Node::Round(_, inside, _)) => self.is_pointer(inside, after.get(1)),
                // `void __error("text") __name(void)`
                _ => after.windows(2).any(|pair| {
                    matches!(pair, [Node::Word(_), Node::Round(_, arguments, _)]
                        if self.are_arguments(arguments))
                }),
            }
    }

    pub(super) fn are_arguments(&self, inside: &[Node]) -> bool {
        inside.is_empty() || self.looks_like_arguments(inside)
    }

    /// Whether the parentheses are those of `(*name)(int)` or `(MACRO *name)(int)`.
    pub(super) fn is_pointer(&self, inside: &[Node], next: Option<&Node>) -> bool {
        let macros = inside
            .iter()
            .take_while(|node| matches!(node, Node::Word(word) if self.code.is_macro_like(*word)))
            .count();
        let is_after_macros = matches!(next, Some(Node::Round(..)));
        inside
            .get(macros)
            .is_some_and(|node| self.code.node_is_star(node))
            && (macros == 0 || is_after_macros)
    }

    /// `int a`, `foo_t a[3]`, `struct { ... } a`... The nodes are read up to `end`.
    fn without_parentheses(
        &self,
        nodes: &[Node],
        end: usize,
        before: &Before,
        has_value: bool,
    ) -> (Declarator, usize) {
        let words = &before.words;
        let are_attributes = || words.iter().all(|&word| self.code.is_reserved(word));
        if words.is_empty() || (before.is_complete && !has_value && are_attributes()) {
            return (Declarator::Nothing, end);
        }
        // `NAME;`
        if let [name] = words[..]
            && !before.has_type
            && !before.has_storage
            && !before.has_qualifier
            && !has_value
            && end == nodes.len()
        {
            return (Declarator::Macro(name), end);
        }
        let name = self.variable_name(words, before);
        let position = nodes[before.words_start..]
            .iter()
            .position(|node| matches!(node, Node::Word(index) if *index == name))
            .map_or(end, |offset| before.words_start + offset);
        let start = before.first_star.unwrap_or(position);
        (Declarator::Variable(name), start)
    }

    /// The name among words that can also be a type before it, and attributes around it.
    fn variable_name(&self, words: &[usize], before: &Before) -> usize {
        let possible = if before.has_type || words.len() == 1 {
            words
        } else {
            &words[1..]
        };
        // `__attribute u32 __name;`
        let possible = match possible
            .iter()
            .rposition(|&word| self.code.is_sized_type(word))
        {
            Some(at) if at + 1 < possible.len() => &possible[at + 1..],
            _ => possible,
        };
        let from_last = || possible.iter().rev().copied();
        from_last()
            .find(|&word| !self.code.is_macro_like(word))
            .or_else(|| from_last().find(|&word| !self.code.is_reserved(word)))
            // `typedef int __attribute __name;`, but `int __name __attribute;`
            .unwrap_or(if before.is_typedef {
                possible[possible.len() - 1]
            } else {
                possible[0]
            })
    }

    /// Something with parentheses, `inside`, at the node `at`.
    fn with_parentheses(
        &self,
        nodes: &[Node],
        at: usize,
        inside: &[Node],
        before: &Before,
        specifiers: &Specifiers,
    ) -> (Declarator, usize) {
        let next = nodes.get(at + 1);
        // The words can also be further: `foo const (*name)(int)`.
        let name = match at.checked_sub(1).map(|previous| &nodes[previous]) {
            Some(Node::Word(word)) if before.words.last() == Some(word) => *word,
            _ => {
                let start = before.first_star.unwrap_or(at);
                return (self.name_inside(inside, next, at), start);
            }
        };
        // `struct a { ... } __aligned(4);`, but not `enum { ... } __name();`
        if before.is_complete
            && !before.has_storage
            && !inside.is_empty()
            && !self.looks_like_arguments(inside)
            && before
                .words
                .iter()
                .all(|&word| self.code.is_macro_like(word))
        {
            return (Declarator::Nothing, at);
        }
        let start = before.first_star.unwrap_or(at - 1);
        let declarator = self.called(name, inside, next, at, before, specifiers);
        (declarator, start)
    }

    /// `(*name)(int)`, `(*name(int))[3]` or `(name)(int)`: the name is inside the parentheses.
    fn name_inside(&self, inside: &[Node], next: Option<&Node>, at: usize) -> Declarator {
        let mut name = None;
        let mut has_star = false;
        let cleaned;
        let is_attribute = |node: &Node| self.code.node_mark(node).is_attribute();
        // `int (__attribute__((const)) name)(int)`
        let inside = if inside.iter().any(is_attribute) {
            cleaned = self.without_attributes(inside.to_vec());
            &cleaned
        } else {
            inside
        };
        for node in inside {
            match node {
                star if self.code.node_is_star(star) => {
                    has_star = true;
                    name = None;
                }
                Node::Word(word) if self.code.mark(*word) == Mark::Qualifier => {}
                Node::Word(word) => name = Some(*word),
                Node::Round(_, deeper, _) => {
                    return match name {
                        // The arguments are inside: a function that returns a pointer.
                        Some(name) => Declarator::Function {
                            name,
                            end: at + 1 + usize::from(next.is_some()),
                        },
                        None => self.name_inside(deeper, None, at),
                    };
                }
                Node::Square(..) => break,
                _ => return Declarator::NotUnderstood,
            }
        }
        match name {
            Some(name) if !has_star && next.is_some_and(Node::is_round) => {
                Declarator::Function { name, end: at + 2 }
            }
            Some(name) => Declarator::Variable(name),
            None => Declarator::NotUnderstood,
        }
    }

    /// `name(inside)`, which can be a function, a macro, or a variable with an attribute.
    fn called(
        &self,
        name: usize,
        inside: &[Node],
        next: Option<&Node>,
        at: usize,
        before: &Before,
        specifiers: &Specifiers,
    ) -> Declarator {
        let code = self.code;
        let has_code = specifiers.has_code;
        let others = &before.words[..before.words.len() - 1];
        let has_type = before.has_type;
        let are_arguments = |nodes: &[Node]| self.are_arguments(nodes);
        let starts_with_star = self.is_pointer(inside, next);
        let function = Declarator::Function { name, end: at + 1 };
        let has_values = inside.iter().any(|node| {
            matches!(node, Node::Other(index) if code.tokens[*index].kind != TokenKind::Symbol)
        });

        // Old headers hide the arguments from old compilers: `int name P((int a));`.
        if let [Node::Round(_, arguments, _)] = inside
            && let Some(&real_name) = others.last()
            && are_arguments(arguments)
            && (has_type || others.len() > 1 || !has_code)
        {
            return Declarator::Function {
                name: real_name,
                end: at + 1,
            };
        }
        // `foo_t (*name)(int)`, `foo_t (*name)[3]`
        if starts_with_star && !has_type && others.is_empty() {
            return self.name_inside(inside, next, at);
        }
        if let Some(Node::Round(_, arguments, _)) = next {
            // `foo_t (name)(int a)`
            let is_name = matches!(inside, [Node::Word(_)]) && are_arguments(arguments);
            return if is_name || (starts_with_star && !has_code) {
                self.name_inside(inside, next, at)
            } else {
                Declarator::Macro(name)
            };
        }

        if !has_type && others.is_empty() {
            // `main() { }`, `f(a, b) { }`
            let is_function =
                are_arguments(inside) || (has_code && self.name_list(inside).is_some());
            let can_be_macro = code.is_upper(name) && !specifiers.has_old_arguments;
            return if is_function && !can_be_macro && !has_values {
                function
            } else {
                Declarator::Macro(name)
            };
        }
        if has_code {
            return function;
        }
        if code.is_macro_like(name) && !are_arguments(inside) {
            // `BEGIN FIELD(a);`
            let are_upper = !has_type && others.iter().all(|&word| code.is_upper(word));
            if code.is_upper(name) && are_upper {
                return Declarator::Macro(name);
            }
            // `int name ATTRIBUTE(8);`
            if others.len() > usize::from(!has_type) {
                return Declarator::Variable(self.variable_name(others, before));
            }
            // `static __attribute DEFINE_LOCK(name);`, but not `__u32 NAME(foo_t);`
            let is_type = matches!(inside, [Node::Word(word)] if code.text(*word).ends_with(b"_t"));
            // `NAMES_abc`, then `END(name)` on the next line.
            let is_new_line = || {
                let line = |word: usize| code.source.position(code.tokens[word].start()).line;
                !before.has_storage && others.last().is_some_and(|&last| line(last) != line(name))
            };
            if code.is_upper(name)
                && !has_type
                && (before.has_storage || !is_type)
                && (others.iter().all(|&word| code.is_macro_like(word)) || is_new_line())
            {
                return Declarator::Macro(name);
            }
        }
        // `static unsigned long DECLARE_MAP(name, 8);`
        if has_values {
            Declarator::Macro(name)
        } else {
            function
        }
    }
}
