//! Decides what a declaration declares, once all its parts are known.

use std::ops::Range;

use super::DeclarationKind;
use super::declarator::{Declarator, Specifiers};
use super::node::{Node, Part, collect_words, flatten, group};
use super::words::{ALIAS, WEAK};
use crate::code::{Bracket, Code, Shape};
use crate::mark::Mark;
use crate::token::TokenKind;

/// Something declared. The numbers are indexes of tokens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Found {
    pub kind: DeclarationKind,
    pub name: Option<usize>,
    pub defined: bool,
    pub is_static: bool,
    pub attributes: Attributes,
    /// The braces.
    pub body: Option<(usize, usize)>,
    pub text: Vec<usize>,
}

/// What the attributes say about the name of a function or a variable.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Attributes {
    pub is_weak: bool,
    pub alias: Option<Box<str>>,
}

pub(super) enum Verdict {
    /// Empty for a lone semicolon, an assertion or some assembly.
    Found(Vec<Found>),
    Statement,
    NotUnderstood,
}

/// `struct name`, with its content if it is there.
pub(super) struct TypeHead {
    pub name: Option<usize>,
    pub body: Option<(usize, usize)>,
    /// The index of the node after it.
    pub end: usize,
}

/// A type with a name and a content. The numbers are indexes of tokens.
pub(super) struct NamedType {
    pub keyword: usize,
    pub name: usize,
    pub open: usize,
}

/// `f(a, b)`, which can be the start of an old function: `int f(a, b) int a; char *b; { }`.
pub(super) struct OldStyleHead {
    pub names: Vec<String>,
    /// One of the names is written again after the last semicolon or the closing parenthesis.
    pub names_are_typed: bool,
}

#[derive(Clone, Copy)]
pub(super) struct Classifier<'s, 'a> {
    pub code: Code<'s, 'a>,
}

/// What is open at one place inside an enum.
#[derive(Clone, Default)]
struct InEnum {
    /// For each open brace, whether it is the one of an enum.
    braces: Vec<bool>,
    parentheses: usize,
    after_enum: bool,
    /// Whether the next word is a name.
    is_expected: bool,
    /// `NAMES(a)`, without a comma after it.
    in_macro: bool,
    /// The last names, while nothing follows them: one for each branch of an `#if`.
    lone: Vec<usize>,
    /// Whether a line ended since.
    is_new_line: bool,
}

/// An `#if` inside an enum.
struct Branches {
    before: InEnum,
    /// The end of each branch.
    ends: Vec<InEnum>,
    has_else: bool,
}

impl Classifier<'_, '_> {
    pub fn classify(&self, parts: &[Part]) -> Verdict {
        let code = self.code;
        let Some(nodes) = group(code, parts) else {
            return Verdict::NotUnderstood;
        };
        let has_body = matches!(parts.last(), Some(Part::Braces(..)))
            && self.is_last_brace(&parts[..parts.len() - 1]);
        let attributes = self.attributes(&nodes);
        let commas = nodes.iter().filter_map(|node| match node {
            Node::Other(index) if !attributes.is_empty() && code.is(*index, ",") => Some(*index),
            _ => None,
        });
        let commas: Vec<_> = commas.collect();
        let mut nodes = self.without_attributes(nodes);
        if nodes.last().is_some_and(|node| code.node_is(node, ";")) {
            nodes.pop();
        }
        match nodes.first() {
            None => return Verdict::Found(Vec::new()),
            Some(first) if code.node_mark(first) == Mark::Assert => {
                return Verdict::Found(Vec::new());
            }
            Some(first) if code.node_mark(first) == Mark::Statement => return Verdict::Statement,
            Some(Node::Word(_)) => {}
            // `*a;` and `(*a)();`: without a type, it is `int`.
            Some(first) if code.node_is_star(first) => {}
            Some(Node::Round(_, inside, _)) if self.is_pointer(inside, nodes.get(1)) => {}
            Some(_) => return Verdict::NotUnderstood,
        }

        let mut body = None;
        if has_body && let Some(&Node::Braces(open, close)) = nodes.last() {
            body = Some((open, close));
            nodes.pop();
        }
        // The types of the arguments of an old function say nothing more.
        let mut has_old_arguments = false;
        if nodes.iter().any(|node| code.node_is(node, ";"))
            && let Some(at) = nodes.iter().position(Node::is_round)
        {
            // `int (f)(a) int a; { }`
            let is_after_name = nodes.get(at + 1).is_some_and(Node::is_round);
            nodes.truncate(at + 1 + usize::from(is_after_name));
            has_old_arguments = true;
        }
        self.skip_leading_macros(&mut nodes, body.is_some());

        let mut found = Vec::new();
        self.types(&nodes, &mut found);
        let specifiers = Specifiers::read(code, &nodes, body.is_some(), has_old_arguments);
        if self.declarators(&nodes, &specifiers, body, &mut found) {
            if !attributes.is_empty() {
                self.add_attributes(&attributes, &commas, &mut found);
            }
            Verdict::Found(found)
        } else {
            Verdict::NotUnderstood
        }
    }

    /// `weak` and `alias`, in `__attribute__((weak, alias("name")))` or `[[gnu::weak]]`, and the
    /// token where each one is.
    fn attributes(&self, nodes: &[Node]) -> Vec<(usize, Attributes)> {
        let code = self.code;
        let mut found = Vec::new();
        for (at, node) in nodes.iter().enumerate() {
            let (open, close) = match (node, nodes.get(at + 1)) {
                (Node::Word(word), Some(Node::Round(open, _, close)))
                    if code.mark(*word) == Mark::Attribute =>
                {
                    (*open, *close)
                }
                (Node::Square(open, inside, close), _)
                    if matches!(inside[..], [Node::Square(..)]) =>
                {
                    (*open, *close)
                }
                // For some compilers, it is a word of the language.
                (Node::Word(word), _) if code.is(*word, "__weak") => {
                    let attributes = Attributes {
                        is_weak: true,
                        alias: None,
                    };
                    found.push((*word, attributes));
                    continue;
                }
                _ => continue,
            };
            let mut attributes = Attributes::default();
            let mut inside = code.significant(open + 1..close);
            while let Some(index) = inside.next() {
                if code.is_in(index, WEAK) {
                    attributes.is_weak = true;
                } else if code.is_in(index, ALIAS) {
                    let open = inside.by_ref().next();
                    let is_open = open.is_some_and(|open| code.is(open, "("));
                    let inside = inside.by_ref().take_while(|&index| !code.is(index, ")"));
                    attributes.alias = self.alias(inside).filter(|_| is_open);
                }
            }
            if attributes != Attributes::default() {
                found.push((open, attributes));
            }
        }
        found
    }

    /// The name in `"name"`, or in `TEXT(name)`, where the macro makes a string.
    fn alias(&self, inside: impl Iterator<Item = usize>) -> Option<Box<str>> {
        let mut strings = String::new();
        let mut name = None;
        for index in inside {
            match self.code.tokens[index].kind {
                TokenKind::String => strings += self.code.string(index).trim_matches('"'),
                TokenKind::Word => name = Some(index),
                // What comes next is the name, if it is known.
                _ => name = None,
            }
        }
        if strings.is_empty() {
            name.map(|name| self.code.string(name).into())
        } else {
            Some(strings.into())
        }
    }

    /// Before the first name, an attribute is for all of them. In `int a, b __attribute__((weak));`
    /// it is only for `b`. `commas` are those between the names.
    fn add_attributes(&self, all: &[(usize, Attributes)], commas: &[usize], found: &mut [Found]) {
        use DeclarationKind::{Function, Variable};
        let number_at = |index: usize| commas.partition_point(|&comma| comma < index);
        let names = found
            .iter()
            .filter(|one| matches!(one.kind, Function | Variable));
        let first = names.filter_map(|one| one.name).min();
        for found in found {
            let Some(name) = found
                .name
                .filter(|_| matches!(found.kind, Function | Variable))
            else {
                continue;
            };
            for (index, attributes) in all {
                let is_for_all = first.is_some_and(|first| *index < first);
                if is_for_all || number_at(*index) == number_at(name) {
                    found.attributes.is_weak |= attributes.is_weak;
                    let alias = found.attributes.alias.take();
                    found.attributes.alias = alias.or_else(|| attributes.alias.clone());
                }
            }
        }
    }

    pub(super) fn without_attributes(&self, nodes: Vec<Node>) -> Vec<Node> {
        let mut kept = Vec::with_capacity(nodes.len());
        let mut nodes = nodes.into_iter().peekable();
        while let Some(node) = nodes.next() {
            match &node {
                Node::Word(index) if self.code.mark(*index).is_attribute() => {
                    // `asm volatile ("...")`
                    while nodes
                        .next_if(|next| self.code.node_mark(next) == Mark::Qualifier)
                        .is_some()
                    {}
                    if nodes.next_if(Node::is_round).is_none() {
                        kept.push(node);
                    }
                }
                Node::Word(index) if self.code.mark(*index) == Mark::LoneAttribute => {}
                // `[[attribute]]`
                Node::Square(_, inside, _) if matches!(inside[..], [Node::Square(..)]) => {}
                _ => kept.push(node),
            }
        }
        kept
    }

    /// `__printf(1, 2) int f(...)`: the first macro says nothing about what is declared.
    fn skip_leading_macros(&self, nodes: &mut Vec<Node>, has_body: bool) {
        // The last parentheses are the arguments of the function.
        let last_round = nodes.iter().rposition(Node::is_round);
        let mut start = 0;
        while let [Node::Word(name), Node::Round(..), Node::Word(_), ..] = nodes[start..]
            && !matches!(self.code.mark(name), Mark::TypeOf | Mark::Qualifier)
            // `main() attribute {`
            && (!has_body || last_round > Some(start + 1))
        {
            start += 2;
        }
        nodes.drain(..start);
    }

    /// The structs, unions and enums that are defined, or announced by `struct a;`.
    fn types(&self, nodes: &[Node], found: &mut Vec<Found>) {
        for (at, node) in nodes.iter().enumerate() {
            let Node::Word(keyword) = node else {
                continue;
            };
            let Some(kind) = self.type_kind(*keyword) else {
                continue;
            };
            let head = self.type_head(nodes, at);
            // `struct a;`, maybe after a macro.
            let is_first = nodes[..at].iter().all(|node| {
                matches!(self.code.node_mark(node), Mark::Qualifier | Mark::Storage)
                    && !self.code.node_is(node, "typedef")
                    || matches!(node, Node::Word(word) if self.code.is_upper(*word))
            });
            let is_announced = is_first && head.end == nodes.len() && head.name.is_some();
            if head.body.is_some() || is_announced {
                found.push(Found {
                    kind,
                    name: head.name,
                    defined: head.body.is_some(),
                    is_static: false,
                    attributes: Attributes::default(),
                    body: head.body,
                    text: std::iter::once(*keyword).chain(head.name).collect(),
                });
            }
        }
    }

    pub fn type_kind(&self, keyword: usize) -> Option<DeclarationKind> {
        match &*self.code.text(keyword) {
            b"struct" => Some(DeclarationKind::Struct),
            b"union" => Some(DeclarationKind::Union),
            b"enum" => Some(DeclarationKind::Enum),
            _ => None,
        }
    }

    /// Reads a type from its keyword, `struct`, `union` or `enum`.
    pub fn type_head(&self, nodes: &[Node], keyword: usize) -> TypeHead {
        let rest = &nodes[keyword + 1..];
        let brace = rest
            .iter()
            .position(|node| matches!(node, Node::Braces(..)));
        if let Some(brace) = brace
            && let Node::Braces(open, close) = rest[brace]
            && self.can_be_type_head(&rest[..brace])
        {
            // What comes after a colon is the type of the values of an enum.
            let before = rest[..brace]
                .split(|node| self.code.node_is(node, ":"))
                .next()
                .unwrap_or_default();
            let words: Vec<_> = before
                .iter()
                .enumerate()
                .filter_map(|(at, node)| match node {
                    // A word before parentheses is an attribute.
                    Node::Word(word) if !before.get(at + 1).is_some_and(Node::is_round) => {
                        Some(*word)
                    }
                    _ => None,
                })
                .collect();
            return TypeHead {
                name: (!words.is_empty()).then(|| self.tag(&words)),
                body: Some((open, close)),
                end: keyword + 1 + brace + 1,
            };
        }
        let is_enum =
            matches!(nodes[keyword], Node::Word(keyword) if self.code.is(keyword, "enum"));
        let is_type = |node: &Node| node.is_word() || node.is_round();
        let (name, length) = match rest {
            // `enum color : int;`
            [Node::Word(name), colon, values @ ..]
                if is_enum
                    && self.code.node_is(colon, ":")
                    && values.first().is_some_and(Node::is_word)
                    && values.iter().all(is_type) =>
            {
                (Some(*name), rest.len())
            }
            // `struct NAME(1) a;`
            [Node::Word(name), Node::Round(..), Node::Word(_), ..] if self.code.is_upper(*name) => {
                (Some(*name), 2)
            }
            [Node::Word(name), ..] => (Some(*name), 1),
            _ => (None, 0),
        };
        TypeHead {
            name,
            body: None,
            end: keyword + 1 + length,
        }
    }

    /// Whether these nodes can be between `struct` and `{`: a name, attributes, or the type
    /// of the values of an enum.
    fn can_be_type_head(&self, nodes: &[Node]) -> bool {
        nodes.iter().enumerate().all(|(at, node)| match node {
            Node::Word(_) | Node::Square(..) => true,
            Node::Other(index) => self.code.is(*index, ":"),
            Node::Round(_, inside, _) => {
                let Some(Node::Word(word)) = at.checked_sub(1).map(|before| &nodes[before]) else {
                    return false;
                };
                // `struct A B() {` is a function, but `struct foo ALIGNED() {` is a type.
                let is_function = inside.is_empty()
                    && at == 2
                    && at + 1 == nodes.len()
                    && matches!(nodes[0], Node::Word(name) if self.code.is_upper(name));
                self.code.is_macro_like(*word) && !self.looks_like_arguments(inside) && !is_function
            }
            Node::Braces(..) => false,
        })
    }

    /// The name among the words between `struct` and `{`: the others are attributes.
    fn tag(&self, words: &[usize]) -> usize {
        let is_name = |word: &&usize| !self.code.is_macro_like(**word);
        let last = &words[words.len() - 1];
        *words.iter().find(is_name).unwrap_or(last)
    }

    /// The types with a name and a content among these tokens.
    pub fn named_types(&self, range: Range<usize>) -> Vec<NamedType> {
        let mut types = Vec::new();
        // From the last keyword.
        let mut words = Vec::new();
        // `struct __attribute__((packed)) a {`
        let mut after_attribute = false;
        let mut parentheses = 0usize;
        // How many `[` are open, in `struct [[deprecated]] a {`.
        let mut squares = 0usize;
        // In `int`, for `enum a : int {`.
        let mut in_values = false;
        let is_square = |index| self.code.bracket(index) == Some(Bracket::Open(Shape::Square));
        let mut indexes = self.code.significant(range).peekable();
        while let Some(index) = indexes.next() {
            let is_attribute = !words.is_empty()
                && is_square(index)
                && indexes.peek().is_some_and(|&next| is_square(next));
            if is_attribute || squares > 0 {
                match self.code.bracket(index) {
                    Some(Bracket::Open(Shape::Square)) => squares += 1,
                    Some(Bracket::Close(Shape::Square)) => squares -= 1,
                    _ => {}
                }
                continue;
            }
            if self.code.is(index, "(") && (after_attribute || parentheses > 0) {
                parentheses += 1;
                after_attribute = false;
                continue;
            }
            if parentheses > 0 {
                parentheses -= usize::from(self.code.is(index, ")"));
                continue;
            }
            after_attribute = !words.is_empty() && self.code.mark(index).is_attribute();
            if after_attribute {
                continue;
            }
            if self.code.tokens[index].kind == TokenKind::Word {
                if self.code.mark(index) == Mark::Tag {
                    words.clear();
                    words.push(index);
                    in_values = false;
                } else if !words.is_empty() && !in_values {
                    words.push(index);
                }
                continue;
            }
            let is_before_values = words.len() > 1 && !in_values && self.code.is(index, ":");
            if is_before_values && self.code.is(words[0], "enum") {
                in_values = true;
                continue;
            }
            if words.len() > 1 && self.code.bracket(index) == Some(Bracket::Open(Shape::Curly)) {
                types.push(NamedType {
                    keyword: words[0],
                    name: self.tag(&words[1..]),
                    open: index,
                });
            }
            words.clear();
            in_values = false;
        }
        types
    }

    /// The names of the values of an enum, or of all the enums inside a struct.
    pub fn enum_values(&self, open: usize, close: usize, is_enum: bool) -> Vec<usize> {
        let mut names = Vec::new();
        let mut in_directive = false;
        let mut now = InEnum {
            braces: vec![is_enum],
            is_expected: is_enum,
            ..InEnum::default()
        };
        // The `#if`s that are open.
        let mut branches: Vec<Branches> = Vec::new();
        for index in open + 1..close {
            let token = &self.code.tokens[index];
            if token.kind == TokenKind::Newline {
                in_directive = false;
                now.is_new_line = true;
            }
            if !token.kind.is_significant() || in_directive {
                continue;
            }
            if self.code.is_in(index, &["#", "%:"]) {
                in_directive = true;
                let name = self.code.significant(index + 1..close).next();
                name.inspect(|&name| self.follow_branch(name, &mut now, &mut branches));
                continue;
            }
            let lone = std::mem::take(&mut now.lone);
            match self.code.bracket(index) {
                Some(Bracket::Open(Shape::Curly)) => {
                    now.is_expected = std::mem::take(&mut now.after_enum);
                    now.braces.push(now.is_expected);
                }
                Some(Bracket::Close(Shape::Curly)) => {
                    now.braces.pop();
                    now.is_expected = false;
                }
                Some(Bracket::Open(_)) => {
                    // `NAME(a)`: the macro gives the name, but not in `NAME [[attribute]]`.
                    let is_call = self.code.bracket(index) == Some(Bracket::Open(Shape::Round));
                    if now.parentheses == 0 && !lone.is_empty() && is_call {
                        names.retain(|name| !lone.contains(name));
                        now.in_macro = true;
                    }
                    now.parentheses += 1;
                }
                Some(Bracket::Close(_)) => {
                    now.parentheses = now.parentheses.saturating_sub(1);
                    if now.parentheses == 0 && std::mem::take(&mut now.in_macro) {
                        now.is_expected = true;
                    }
                }
                None if self.code.is_word(index) => {
                    // `NAMES`, then `a,` on the next line: the first one is a macro.
                    if !lone.is_empty() && now.is_new_line && !self.code.is_reserved(index) {
                        names.retain(|name| !lone.contains(name));
                        now.is_expected = true;
                    }
                    if std::mem::take(&mut now.is_expected) {
                        names.push(index);
                        now.lone.push(index);
                        now.is_new_line = false;
                    }
                    now.after_enum |= self.code.is(index, "enum");
                }
                None if self.code.is(index, ";") => now.after_enum = false,
                None if now.parentheses == 0 && self.code.is(index, ",") => {
                    now.is_expected = now.braces.last() == Some(&true);
                }
                None => {}
            }
        }
        names
    }

    /// Reads an `#if`, or one of its branches: each one follows what is before the `#if`, not the other ones.
    fn follow_branch(&self, name: usize, now: &mut InEnum, branches: &mut Vec<Branches>) {
        if self.code.is_in(name, &["if", "ifdef", "ifndef"]) {
            branches.push(Branches {
                before: now.clone(),
                ends: Vec::new(),
                has_else: false,
            });
        } else if self
            .code
            .is_in(name, &["else", "elif", "elifdef", "elifndef"])
        {
            if let Some(open) = branches.last_mut() {
                open.has_else |= self.code.is(name, "else");
                open.ends.push(std::mem::replace(now, open.before.clone()));
            }
        } else if self.code.is(name, "endif")
            && let Some(mut open) = branches.pop()
        {
            if !open.has_else {
                open.ends.push(open.before);
            }
            for end in open.ends {
                now.is_expected |= end.is_expected;
                now.lone.extend(end.lone);
            }
        }
    }

    /// The names declared after the type: `*b` and `c[2]` in `int *b, c[2];`. False when they
    /// can't be understood.
    fn declarators(
        &self,
        nodes: &[Node],
        specifiers: &Specifiers,
        body: Option<(usize, usize)>,
        found: &mut Vec<Found>,
    ) -> bool {
        use DeclarationKind::*;
        let code = self.code;
        let mut type_end = 0;
        for (number, segment) in nodes.split(|node| code.node_is(node, ",")).enumerate() {
            let is_first = number == 0;
            let value = segment.iter().position(|node| code.node_is(node, "="));
            let value = value.or_else(|| self.old_value(segment, is_first));
            let declared = &segment[..value.unwrap_or(segment.len())];
            let (declarator, start) =
                self.declarator(declared, is_first, specifiers, value.is_some());
            if is_first {
                type_end = start;
            }

            let (kind, name, length) = match declarator {
                Declarator::NotUnderstood => return false,
                Declarator::Nothing => {
                    // `struct a { ... };` and `int;` declare no name.
                    let is_alone = is_first && segment.len() == nodes.len();
                    let is_type = !found.is_empty() || declared.iter().all(Node::is_word);
                    return is_alone && (is_type || value.is_some());
                }
                Declarator::Macro(name) => (MacroUse, name, declared.len()),
                Declarator::Function { name, end } => (Function, name, end),
                Declarator::Variable(name) => (Variable, name, declared.len()),
            };
            let kind = if specifiers.is_typedef && kind != MacroUse {
                Typedef
            } else {
                kind
            };
            let can_have_body = matches!(kind, Function | MacroUse);
            let mut text = Vec::new();
            if !is_first {
                flatten(&nodes[..type_end], &mut text);
            }
            flatten(&declared[..length], &mut text);
            found.push(Found {
                kind,
                name: Some(name),
                defined: match kind {
                    Function | MacroUse => body.is_some(),
                    Variable => !specifiers.is_extern || value.is_some(),
                    _ => true,
                },
                is_static: specifiers.is_static,
                attributes: Attributes::default(),
                body: body.filter(|_| can_have_body),
                text,
            });
            if kind == MacroUse {
                return true;
            }
        }
        // The code of a function must belong to something.
        body.is_none() || found.iter().any(|found| found.body == body)
    }

    /// Whether a `{` after these parts opens the code of a function, which ends the declaration.
    /// Otherwise it opens the content of a type or a value, and something can follow.
    pub fn is_last_brace(&self, parts: &[Part]) -> bool {
        let Some(nodes) = group(self.code, parts) else {
            return true;
        };
        // `int f(a) int a; {`, but not `int f(a) int a; struct {`
        let last = nodes.rsplit(|node| self.code.node_is(node, ";")).next();
        let nodes = last.unwrap_or_default();
        if nodes.iter().any(|node| self.code.node_is(node, "=")) {
            return false;
        }
        let keyword = nodes
            .iter()
            .rposition(|node| self.code.node_mark(node) == Mark::Tag);
        !keyword.is_some_and(|at| self.can_be_type_head(&nodes[at + 1..]))
    }

    /// Whether the last parts are `NAME(...)`, in upper case.
    pub fn ends_with_macro(&self, parts: &[Part]) -> bool {
        group(self.code, parts).is_some_and(|nodes| {
            matches!(nodes[..], [.., Node::Word(name), Node::Round(..)] if self.code.is_upper(name))
        })
    }

    /// Whether the parts are only `NAME(...)`, maybe after other macros such as `BEGIN`: it can
    /// be a whole declaration without a semicolon.
    pub fn is_lone_macro(&self, parts: &[Part]) -> bool {
        let code = self.code;
        let Some(nodes) = group(code, parts) else {
            return false;
        };
        let [before @ .., Node::Word(name), Node::Round(..)] = &nodes[..] else {
            return false;
        };
        let can_be_macro = code.is_upper(*name) || !code.is_reserved(*name);
        let mark = code.mark(*name);
        let is_keyword = matches!(mark, Mark::TypeOf | Mark::Qualifier) || mark.is_attribute();
        let is_after_macros = code.is_upper(*name)
            && before
                .iter()
                .all(|node| matches!(node, Node::Word(word) if code.is_upper(*word)));
        can_be_macro && !is_keyword && (before.is_empty() || is_after_macros)
    }

    /// Whether braces contain values, and not the fields of a type: `class a { int b; };` is C++.
    fn are_values(&self, open: usize, close: usize) -> bool {
        let mut inside = self.code.significant(open + 1..close).peekable();
        inside.peek().is_some() && !inside.any(|index| self.code.is(index, ";"))
    }

    /// Where the value starts in `int a 5` and `int a[] { 1, 2 }`: before 1978, there was no `=`.
    fn old_value(&self, nodes: &[Node], is_first: bool) -> Option<usize> {
        let code = self.code;
        let is_value = |node: &Node| match node {
            Node::Braces(open, close) => self.are_values(*open, *close),
            Node::Other(index) => {
                code.tokens[*index].kind != TokenKind::Symbol || code.is_in(*index, &["-", "&"])
            }
            _ => false,
        };
        // `struct a { ... }`
        let is_content = |at: usize| {
            let is_keyword = |node: &Node| code.node_mark(node) == Mark::Tag;
            let keyword = nodes[..at].iter().rposition(is_keyword);
            matches!(nodes[at], Node::Braces(..))
                && keyword.is_some_and(|keyword| self.type_head(nodes, keyword).end == at + 1)
        };
        let value = (1..nodes.len()).find(|&at| {
            let is_after_name = match &nodes[at - 1] {
                Node::Word(word) => code.mark(*word) == Mark::None,
                before => matches!(before, Node::Square(..)),
            };
            is_after_name && is_value(&nodes[at]) && !is_content(at)
        })?;
        // For `b` in `int a 1, b 2;`, the type is before `a`.
        let has_type = !is_first || value > 1;
        let is_simple = !nodes[..value].iter().any(Node::is_round);
        (is_simple && has_type).then_some(value)
    }

    /// Whether these parts, then something in braces, are a variable and its value: `int a[] {`.
    /// What comes after the braces is not known here.
    pub fn is_old_value(&self, parts: &[Part], braces: Part) -> bool {
        let all: Vec<_> = parts.iter().copied().chain([braces]).collect();
        group(self.code, &all).is_some_and(|nodes| {
            let nodes = self.without_attributes(nodes);
            let last = nodes.rsplit(|node| self.code.node_is(node, ",")).next();
            last.is_some_and(|last| {
                let is_first = last.len() == nodes.len();
                self.old_value(last, is_first) == Some(last.len() - 1)
            })
        })
    }

    pub fn old_style_head(&self, parts: &[Part]) -> Option<OldStyleHead> {
        let nodes = self.without_attributes(group(self.code, parts)?);
        let mut at = nodes.iter().position(Node::is_round)?;
        // `int (f)(a) int a; { }`
        let is_name_inside = matches!(&nodes[at], Node::Round(_, inside, _)
            if self.without_attributes(inside.clone()).iter().all(Node::is_word));
        if is_name_inside && nodes.get(at + 1).is_some_and(Node::is_round) {
            at += 1;
        }
        let Node::Round(_, inside, _) = &nodes[at] else {
            return None;
        };
        if at == 0 || !(nodes[at - 1].is_word() || is_name_inside) {
            return None;
        }
        let names = self.name_list(inside)?;
        let last_semicolon = nodes
            .iter()
            .rposition(|node| self.code.node_is(node, ";"))
            .unwrap_or(at);
        let mut words = Vec::new();
        collect_words(&nodes[last_semicolon + 1..], &mut words);
        // `int f(a), b;` is not an old function.
        let names_are_typed = nodes.get(at + 1).is_some_and(Node::is_word)
            && words
                .iter()
                .any(|&word| names.contains(&self.code.string(word)))
            // `f(a)`, then `NAME;`
            || matches!(nodes[last_semicolon + 1..], [Node::Word(word)] if self.code.is_upper(word));
        Some(OldStyleHead {
            names,
            names_are_typed,
        })
    }

    /// `a, b, c`, without any type.
    pub fn name_list(&self, inside: &[Node]) -> Option<Vec<String>> {
        inside
            .split(|node| self.code.node_is(node, ","))
            .map(|part| match part {
                [Node::Word(index)] if self.code.mark(*index) != Mark::Type => {
                    Some(self.code.string(*index))
                }
                _ => None,
            })
            .collect()
    }

    /// Whether this can be the typed arguments of a function: `int a, char *b`.
    pub fn looks_like_arguments(&self, inside: &[Node]) -> bool {
        let first = inside
            .split(|node| self.code.node_is(node, ","))
            .next()
            .unwrap_or_default();
        match first {
            [Node::Word(index)] => self.code.mark(*index) == Mark::Type,
            [Node::Other(index)] => self.code.is(*index, "..."),
            // `f(void (*const (g)(int)))`, but not `f(g(a))`.
            [Node::Word(index), Node::Round(..)] => self.code.mark(*index) == Mark::Type,
            [Node::Word(_), rest @ ..] => rest.iter().all(|node| match node {
                Node::Other(_) => self.code.node_is_star(node),
                Node::Braces(..) => false,
                _ => true,
            }),
            _ => false,
        }
    }
}
