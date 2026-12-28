//! Where a line that is too long is cut. As `clang-format` does it: each break has a cost, and the cheapest way to stay below the
//! limit is searched.
//!
//! The names of `clang-format` are given, so that its code can be compared: `ContinuationIndenter.cpp` for the columns,
//! `TokenAnnotator.cpp` for the costs.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashSet};
use std::ops::Range;

use super::pieces::{Kind, Pieces, Role, is_assignment, is_basic_type, strength};
use super::style::Style;

/// After this number of ways, those that only differ in what is open are not told apart.
const MANY_WAYS: usize = 20_000;

/// A line with more ways than this stays as it is.
const MOST_WAYS: usize = 200_000;

/// What the operators are worth: `prec::Level`.
mod level {
    pub const UNKNOWN: u8 = 0;
    pub const COMMA: u8 = 1;
    pub const ASSIGNMENT: u8 = 2;
    pub const CONDITIONAL: u8 = 3;
    pub const LOGICAL_OR: u8 = 4;
    pub const EQUALITY: u8 = 9;
    pub const RELATIONAL: u8 = 10;
    pub const MEMBER: u8 = 15;
    pub const UNARY: u8 = MEMBER + 1;
    pub const ARROW: u8 = MEMBER + 2;
}

/// What a name is in a declaration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Name {
    None,
    /// `a` in `int a`: `TT_StartOfName`.
    Variable,
    /// `f` in `int f(void)`: `TT_FunctionDeclarationName`.
    Function,
}

#[derive(Clone, Debug)]
struct Token<'t> {
    /// The number of its first piece: a comment can be before it.
    first: usize,
    text: &'t [u8],
    kind: Kind,
    role: Role,
    width: usize,
    /// Before it, on the same line.
    spaces: usize,
    /// The other bracket, in the line.
    pair: Option<usize>,
    name: Name,
    /// `?`, or the `:` that goes with it.
    is_conditional: bool,
    /// How many brackets are around it.
    nesting: usize,
    /// `BindingStrength`
    binding: usize,
    /// How many things are between these brackets.
    parameters: usize,
    /// Among the operators of the same expression.
    number: usize,
    next_operator: Option<usize>,
    /// The expressions that start here: `FakeLParens`.
    starts: Vec<u8>,
    /// How many end here.
    ends: usize,
    starts_binary: bool,
    ends_binary: bool,
    can_break: bool,
    must_break: bool,
    cost: usize,
}

impl Token<'_> {
    fn is(&self, text: &[u8]) -> bool {
        self.text == text
    }

    fn is_member(&self) -> bool {
        self.kind == Kind::Symbol && (self.is(b".") || self.is(b"->"))
    }

    fn opens(&self) -> bool {
        self.kind == Kind::Symbol && matches!(self.text, b"(" | b"[" | b"{")
    }

    fn closes(&self) -> bool {
        self.kind == Kind::Symbol && matches!(self.text, b")" | b"]" | b"}")
    }

    fn is_binary(&self) -> bool {
        self.role == Role::Binary
    }

    /// `getPrecedence`
    fn level(&self) -> u8 {
        if self.kind == Kind::Symbol && self.is(b",") {
            return level::COMMA;
        }
        if self.is_conditional {
            return level::CONDITIONAL;
        }
        if !self.is_binary() {
            return level::UNKNOWN;
        }
        if is_assignment(self.text) {
            return level::ASSIGNMENT;
        }
        match strength(self.text) {
            // There is one for `<=>` between the relations and the shifts.
            Some(strength @ 8..) => strength + 4,
            Some(strength) => strength + 3,
            None => level::UNKNOWN,
        }
    }
}

/// What is open around a token: `ParenState`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Open {
    indent: usize,
    last_space: usize,
    nested_block: usize,
    /// The columns of what comes first, or 0.
    question: usize,
    first_shift: usize,
    call: usize,
    function: usize,
    subscripts: usize,
    variable: usize,
    breaks_before_close: bool,
    avoids_packing: bool,
    breaks_before_parameter: bool,
    is_stuck: bool,
    is_stuck_in_operand: bool,
    has_break: bool,
    has_whole_calls: bool,
    is_chained: bool,
    /// The last operator starts a line.
    is_operator_wrapped: bool,
}

impl Open {
    fn new(indent: usize, last_space: usize) -> Self {
        Self {
            indent,
            last_space,
            nested_block: indent,
            question: 0,
            first_shift: 0,
            call: 0,
            function: 0,
            subscripts: 0,
            variable: 0,
            breaks_before_close: false,
            avoids_packing: false,
            breaks_before_parameter: false,
            is_stuck: false,
            is_stuck_in_operand: false,
            has_break: false,
            has_whole_calls: false,
            is_chained: false,
            is_operator_wrapped: true,
        }
    }
}

/// `LineState`
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct State {
    column: usize,
    next: usize,
    /// The nesting at the start of the line, and the lowest one since.
    start_level: usize,
    lowest_level: usize,
    string: usize,
    opens: Vec<Open>,
}

impl State {
    fn open(&mut self) -> &mut Open {
        self.opens
            .last_mut()
            .expect("the line itself is never closed")
    }
}

/// What a line is.
#[derive(Clone, Copy, Debug)]
pub struct Line {
    /// The column of its first piece.
    pub column: usize,
    /// It is outside of the functions, or in a structure.
    pub is_declaration: bool,
    /// It is in a list of values that has several lines.
    pub is_row: bool,
}

pub struct Wrapper<'s, 't> {
    style: &'s Style,
    line: Line,
    tokens: Vec<Token<'t>>,
    /// It declares or defines a function.
    is_function: bool,
}

impl<'s, 't> Wrapper<'s, 't> {
    /// `spaces` is what is before each piece when they are all on the same line.
    pub fn new(
        style: &'s Style,
        line: Line,
        pieces: &Pieces<'t>,
        range: Range<usize>,
        spaces: &[usize],
    ) -> Self {
        let width = |at: usize| String::from_utf8_lossy(pieces.get(at)).chars().count();
        let mut numbers = vec![0; range.len()];
        let mut tokens: Vec<Token> = Vec::with_capacity(range.len());
        // A comment that goes with the next piece: its number, what is before it, and its width.
        let mut comment: Option<(usize, usize, usize)> = None;
        for (at, &spaces) in range.clone().zip(spaces) {
            let piece = &pieces.list[at];
            let text = pieces.get(at);
            if piece.kind == Kind::Comment {
                let last = tokens.last_mut();
                match last.filter(|last| !last.opens() && !last.is(b",") && !last.is(b";")) {
                    Some(last) => last.width += spaces + width(at),
                    None => comment = Some((at, spaces, width(at))),
                }
                continue;
            }
            numbers[at - range.start] = tokens.len();
            let (first, spaces, before) = match comment.take() {
                Some((first, own, width)) => (first, own, width + spaces),
                None => (at, spaces, 0),
            };
            tokens.push(Token {
                first,
                text,
                kind: piece.kind,
                role: piece.role,
                width: before + width(at),
                spaces,
                pair: piece.pair.filter(|pair| range.contains(pair)),
                name: Name::None,
                is_conditional: false,
                nesting: 0,
                binding: 1,
                parameters: 0,
                number: 0,
                next_operator: None,
                starts: Vec::new(),
                ends: 0,
                starts_binary: false,
                ends_binary: false,
                can_break: false,
                must_break: false,
                cost: 0,
            });
        }
        for token in &mut tokens {
            token.pair = token.pair.map(|pair| numbers[pair - range.start]);
        }
        let mut found = Self {
            style,
            line,
            tokens,
            is_function: false,
        };
        found.annotate(pieces);
        found
    }

    /// The pieces that start a line, and their columns. `None` when it is too hard.
    pub fn run(&self) -> Option<Vec<(usize, usize)>> {
        let count = self.tokens.len();
        let width: usize = self.tokens.iter().map(|one| one.spaces + one.width).sum();
        let has_break = self.tokens.iter().skip(1).any(|one| one.must_break);
        if !has_break
            && self.line.column + width - self.tokens.first()?.spaces <= self.style.columns
        {
            return Some(Vec::new());
        }
        let mut state = State {
            column: self.line.column,
            next: 0,
            start_level: 0,
            lowest_level: 0,
            string: 0,
            opens: vec![Open::new(self.line.column, self.line.column)],
        };
        self.follow(&mut state, false);
        // Each way, with the one before it, and the column of its last piece when it starts a line.
        let mut ways: Vec<(usize, Option<usize>)> = vec![(0, None)];
        let mut states: Vec<Option<State>> = vec![Some(state)];
        let mut queue = BinaryHeap::from([(Reverse((0usize, 0usize)), 0usize)]);
        let mut seen: HashSet<State> = HashSet::new();
        while let Some((Reverse((cost, _)), way)) = queue.pop() {
            let state = states[way].take()?;
            if state.next == count {
                let mut found = Vec::new();
                let (mut way, mut at) = (way, count);
                while way != 0 {
                    at -= 1;
                    let (before, column) = ways[way];
                    found.extend(column.map(|column| (self.tokens[at].first, column)));
                    way = before;
                }
                found.reverse();
                return Some(found);
            }
            let mut key = state.clone();
            if ways.len() > MANY_WAYS {
                key.opens.truncate(1);
            }
            if !seen.insert(key) {
                continue;
            }
            if ways.len() > MOST_WAYS {
                return None;
            }
            for breaks in [false, true] {
                if breaks && !self.can_break(&state) || !breaks && self.must_break(&state) {
                    continue;
                }
                let mut next = state.clone();
                let more = self.add(&mut next, breaks);
                let column = breaks.then(|| next.column - self.tokens[state.next].width);
                ways.push((way, column));
                states.push(Some(next));
                queue.push((Reverse((cost + more, ways.len())), ways.len() - 1));
            }
        }
        None
    }

    // What each token is.

    fn annotate(&mut self, pieces: &Pieces) {
        self.brackets();
        self.names(pieces);
        let end = self.parse(0, level::UNKNOWN);
        debug_assert!(end >= self.tokens.len() || self.tokens[end].closes());
        for at in 1..self.tokens.len() {
            let (left, right) = (&self.tokens[at - 1], &self.tokens[at]);
            let must_break = left.kind == Kind::Text && right.kind == Kind::Text;
            let can_break = must_break || self.can_break_between(at);
            let cost = 20 * right.binding + self.cost(at);
            let token = &mut self.tokens[at];
            (token.must_break, token.can_break, token.cost) = (must_break, can_break, cost);
        }
    }

    fn brackets(&mut self) {
        let mut nesting = usize::from(self.line.is_row);
        let mut binding = vec![1 + nesting];
        let mut questions: Vec<usize> = vec![0];
        for at in 0..self.tokens.len() {
            let token = &mut self.tokens[at];
            token.nesting = nesting;
            token.binding = *binding.last().expect("the first one stays");
            if token.kind != Kind::Symbol {
                continue;
            }
            match token.text {
                b"?" => {
                    token.is_conditional = true;
                    *questions.last_mut().expect("the first one stays") += 1;
                }
                b":" => {
                    let questions = questions.last_mut().expect("the first one stays");
                    if *questions > 0 {
                        token.is_conditional = true;
                        *questions -= 1;
                    }
                }
                _ => {}
            }
            if token.opens() {
                let more = if token.is(b"[") { 10 } else { 1 };
                binding.push(token.binding + more);
                questions.push(0);
                nesting += 1;
                let close = token.pair;
                let inside = at + 1..close.unwrap_or(at + 1);
                let mut commas = 0;
                let mut depth = 0;
                for one in &self.tokens[inside.clone()] {
                    depth += usize::from(one.opens());
                    commas += usize::from(depth == 0 && one.kind == Kind::Symbol && one.is(b","));
                    depth = depth.saturating_sub(usize::from(one.closes()));
                }
                self.tokens[at].parameters = if inside.is_empty() { 0 } else { commas + 1 };
            } else if token.closes() && binding.len() > 1 {
                nesting -= 1;
                token.nesting = nesting;
                binding.pop();
                questions.pop();
            }
        }
    }

    fn names(&mut self, pieces: &Pieces) {
        const NOT_NAMES: [&[u8]; 14] = [
            b"const",
            b"volatile",
            b"struct",
            b"union",
            b"enum",
            b"static",
            b"extern",
            b"inline",
            b"return",
            b"if",
            b"while",
            b"for",
            b"switch",
            b"sizeof",
        ];
        let is_word = |token: &Token| token.kind == Kind::Word && !NOT_NAMES.contains(&token.text);
        let mut last: Option<usize> = None;
        let mut is_value = false;
        for at in 0..self.tokens.len() {
            let token = &self.tokens[at];
            if token.nesting == 0 && token.level() == level::ASSIGNMENT {
                is_value = true;
            }
            // `const` between the type and the name changes nothing.
            if token.kind == Kind::Word && matches!(token.text, b"const" | b"volatile") {
                continue;
            }
            if is_word(token)
                && !is_basic_type(token.text)
                && let Some(before) = last
            {
                let left = &self.tokens[before];
                let is_type = left.role == Role::Pointer
                    || left.kind == Kind::Word
                        && (is_word(left) || pieces.list[left.first].is_type)
                        && !matches!(
                            left.text,
                            b"struct" | b"union" | b"enum" | b"goto" | b"else" | b"do" | b"case"
                        );
                let next = self.tokens.get(at + 1);
                let is_call = next.is_some_and(|next| next.kind == Kind::Symbol && next.is(b"("));
                if is_type && !(token.nesting == 0 && is_value) {
                    let is_function = is_call && token.nesting == 0 && self.line.is_declaration;
                    let name = if is_function {
                        Name::Function
                    } else {
                        Name::Variable
                    };
                    self.tokens[at].name = name;
                }
            }
            last = Some(at);
        }
        // `MightBeFunctionDecl`
        let mut outside = self.tokens.iter().filter(|one| one.nesting == 0);
        let first = outside.find(|one| one.is(b"(") || one.level() == level::ASSIGNMENT);
        self.is_function = self.line.is_declaration && first.is_some_and(|one| one.is(b"("));
    }

    /// Finds the expressions, and what they are inside: `ExpressionParser`. Gives the end of what was read.
    fn parse(&mut self, mut at: usize, level: u8) -> usize {
        while level < level::MEMBER && self.tokens.get(at).is_some_and(|one| one.is(b"return")) {
            at += 1;
        }
        if at >= self.tokens.len() || level > level::ARROW {
            return at;
        }
        match level {
            level::CONDITIONAL => return self.parse_conditional(at),
            level::UNARY => {
                let start = at;
                while self
                    .tokens
                    .get(at)
                    .is_some_and(|one| one.role == Role::Unary)
                {
                    at += 1;
                }
                let unary = start..at;
                at = self.parse(at, level::ARROW);
                for one in unary.rev() {
                    self.group(one, level::UNKNOWN, at);
                }
                return at;
            }
            _ => {}
        }
        let start = at;
        let mut latest: Option<usize> = None;
        let mut number = 0;
        while at < self.tokens.len() {
            at = self.parse(at, level + 1);
            let own = self.level_at(at);
            let Some(token) = self.tokens.get(at) else {
                break;
            };
            let is_end = token.closes()
                || own.is_some_and(|own| own < level)
                || own == Some(level::CONDITIONAL) && level == level::ASSIGNMENT && token.is(b":");
            if is_end {
                break;
            }
            if token.opens() {
                at += 1;
                while self.tokens.get(at).is_some_and(|one| !one.closes()) {
                    let next = self.parse(at, level::UNKNOWN);
                    // Something is not understood: it can't stay at the same place.
                    at = next.max(at + usize::from(next == at));
                }
                at += 1;
                continue;
            }
            if own == Some(level) {
                if let Some(latest) = latest {
                    self.tokens[latest].next_operator = Some(at);
                }
                latest = Some(at);
                self.tokens[at].number = number;
                number += 1;
            }
            at += 1;
        }
        at = at.min(self.tokens.len());
        if latest.is_some() && (at < self.tokens.len() || level > 0) {
            let level = if level == level::ARROW {
                level::UNKNOWN
            } else {
                level
            };
            self.group(start, level, at);
        }
        at
    }

    fn parse_conditional(&mut self, start: usize) -> usize {
        let is_there =
            |this: &Self, at: usize| this.tokens.get(at).is_some_and(|one| one.is_conditional);
        let mut at = self.parse(start, level::LOGICAL_OR);
        if !is_there(self, at) || !self.tokens[at].is(b"?") {
            return at;
        }
        at = self.parse(at + 1, level::ASSIGNMENT);
        if !is_there(self, at) {
            return at;
        }
        at = self.parse(at + 1, level::ASSIGNMENT);
        self.group(start, level::CONDITIONAL, at);
        at
    }

    fn level_at(&self, at: usize) -> Option<u8> {
        let token = self.tokens.get(at)?;
        if token.kind == Kind::Symbol && token.is(b";") {
            return Some(0);
        }
        if token.is_member() {
            return Some(level::ARROW);
        }
        let level = token.level();
        (level != level::UNKNOWN).then_some(level)
    }

    /// `addFakeParenthesis`
    fn group(&mut self, start: usize, level: u8, end: usize) {
        if start >= end {
            return;
        }
        self.tokens[start].starts.push(level);
        self.tokens[start].starts_binary |= level > level::UNKNOWN;
        self.tokens[end - 1].ends += 1;
        self.tokens[end - 1].ends_binary |= level > level::UNKNOWN;
    }

    /// `canBreakBefore`
    fn can_break_between(&self, at: usize) -> bool {
        let (left, right) = (&self.tokens[at - 1], &self.tokens[at]);
        if right.name != Name::None {
            return true;
        }
        if right.is_conditional {
            return self.style.breaks_before_ternary;
        }
        if left.is_conditional {
            return !self.style.breaks_before_ternary;
        }
        if left.is(b"=") && right.is(b"{") && !self.style.has_tight_lists {
            return false;
        }
        if right.closes() || right.kind == Kind::Symbol && right.is(b":") {
            return false;
        }
        if left.kind == Kind::Word && right.kind == Kind::Text {
            return true;
        }
        if left.is_binary() && !left.is(b"<<") {
            return true;
        }
        if right.kind == Kind::Symbol && right.is(b"<<") || right.is_member() {
            return true;
        }
        if left.kind == Kind::Word {
            return matches!(left.text, b"struct" | b"union")
                || right.is(b"[") && right.kind == Kind::Symbol;
        }
        match left.text {
            b"," | b";" | b"{" | b"(" => left.kind == Kind::Symbol,
            b")" => right.kind == Kind::Word || right.is(b"["),
            b"]" => right.is(b"["),
            _ => false,
        }
    }

    /// `splitPenalty`
    fn cost(&self, at: usize) -> usize {
        let (left, right) = (&self.tokens[at - 1], &self.tokens[at]);
        let style = self.style;
        let is_loop = self.tokens[0].is(b"for");
        if left.is(b";") {
            return 0;
        }
        if right.is(b"[") && right.kind == Kind::Symbol {
            return if left.is(b"]") { 200 } else { 500 };
        }
        if right.name != Name::None {
            if left.name == Name::Variable {
                return 110;
            }
            return match self.is_function && right.nesting == 0 {
                true => style.cost_of_return_type,
                false => 200,
            };
        }
        if left.is(b"=") && right.is(b"{") {
            return 160;
        }
        if left.role == Role::Cast {
            return 100;
        }
        if left.kind == Kind::Word && matches!(left.text, b"struct" | b"union") {
            return 5000;
        }
        if right.is_member() {
            let next = right.next_operator;
            let is_call = next.is_some_and(|next| self.tokens[next - 1].closes());
            return if is_call { 35 } else { 150 };
        }
        if is_loop && left.is(b"=") {
            return 4;
        }
        if left.is(b",") && left.kind == Kind::Symbol {
            return 1;
        }
        if left.is(b"(") && self.is_function && style.aligns_after_open {
            return 100;
        }
        if left.is(b"(") && at >= 2 && self.tokens[at - 2].is(b"for") {
            return 1000;
        }
        if left.is(b"=") && left.is_binary() && self.is_function {
            return 110;
        }
        if left.opens() {
            if !style.aligns_after_open && (left.parameters <= 1 || style.allows_all_arguments) {
                return 0;
            }
            if left.is(b"{") && !style.has_tight_lists {
                return 19;
            }
            return match left.parameters > 1 {
                true => style.cost_of_first_parameter,
                false => 19,
            };
        }
        if left.role == Role::Unary {
            return 60;
        }
        if right.is(b"<<") && left.kind == Kind::Text {
            return 1;
        }
        let level = match left.level() {
            level::UNKNOWN => right.level(),
            level => level,
        };
        match level {
            level::UNKNOWN => 3,
            level::ASSIGNMENT => style.cost_of_assignment,
            level => usize::from(level),
        }
    }

    // Where the next token can go.

    /// `canBreak`
    fn can_break(&self, state: &State) -> bool {
        let (current, previous) = (&self.tokens[state.next], &self.tokens[state.next - 1]);
        let open = state.opens.last().expect("the line itself is never closed");
        if !current.can_break && !(open.breaks_before_close && current.is(b"}")) {
            return false;
        }
        // A row starts with its first value.
        if self.line.is_row && state.next == 1 {
            return false;
        }
        let before = state.next.checked_sub(2).map(|at| &self.tokens[at]);
        if !current.must_break
            && previous.is(b"{")
            && before.is_some_and(|one| matches!(one.text, b"{" | b"(" | b","))
        {
            return false;
        }
        if previous.opens()
            && !previous.is(b"{")
            && state.lowest_level < state.start_level
            && state.lowest_level < current.nesting
        {
            return false;
        }
        if current.is_member() && open.has_whole_calls {
            return false;
        }
        // Not after a type that is very short.
        if current.name == Name::Function && state.column < 6 {
            return false;
        }
        let is_operator = current.is_binary() || current.is(b",");
        if !is_operator && open.is_stuck_in_operand {
            return false;
        }
        !open.is_stuck
    }

    /// `mustBreak`
    fn must_break(&self, state: &State) -> bool {
        let at = state.next;
        let (current, previous) = (&self.tokens[at], &self.tokens[at - 1]);
        let open = state.opens.last().expect("the line itself is never closed");
        if current.must_break || open.breaks_before_close && current.is(b"}") {
            return true;
        }
        let is_ternary = match self.style.breaks_before_ternary {
            true => current.is_conditional && !previous.is(b"?"),
            false => previous.is_conditional,
        };
        let is_next = previous.kind == Kind::Symbol && matches!(previous.text, b"," | b";");
        if (is_next || is_ternary)
            && open.breaks_before_parameter
            && !matches!(current.text, b")" | b"}")
        {
            return true;
        }
        let is_colon = match self.style.breaks_before_ternary {
            true => current.is_conditional && current.is(b":"),
            false => previous.is_conditional && previous.is(b":"),
        };
        if open.is_chained && is_colon {
            return true;
        }
        if previous.is_binary() && current.can_break {
            // What breaks inside the left side hides the operator.
            let level = previous.level();
            let is_comparison = matches!(level, level::RELATIONAL | level::EQUALITY);
            let is_left_binary = at >= 2 && self.tokens[at - 2].ends_binary;
            if (!is_comparison || is_left_binary)
                && level != level::ASSIGNMENT
                && open.breaks_before_parameter
            {
                return true;
            }
        }
        if current.is_member() {
            let column = self.new_column(state);
            let length = self.length_to_operator(at);
            if state.column + length > self.style.columns
                && (state.column > column || current.nesting < state.start_level)
            {
                return true;
            }
            if previous.closes() && (open.call != 0 || open.breaks_before_parameter) {
                return true;
            }
        }
        current.name == Name::Function && open.breaks_before_parameter
    }

    /// `getLengthToNextOperator`
    fn length_to_operator(&self, at: usize) -> usize {
        let Some(end) = self.tokens[at].next_operator else {
            return 0;
        };
        let width = |one: &Token| one.spaces + one.width;
        self.tokens[at + 1..=end].iter().map(width).sum::<usize>()
    }

    /// `addTokenToState`. Gives the cost.
    fn add(&self, state: &mut State, breaks: bool) -> usize {
        let cost = match breaks {
            true => self.add_on_new_line(state),
            false => {
                self.add_on_line(state);
                0
            }
        };
        cost + self.follow(state, breaks)
    }

    /// `addTokenOnCurrentLine`
    fn add_on_line(&self, state: &mut State) {
        let at = state.next;
        let (current, previous) = (&self.tokens[at], &self.tokens[at - 1]);
        let is_loop = self.tokens[0].is(b"for");
        let column = state.column;
        let count = state.opens.len();
        let has_outer_call = count > 1 && state.opens[count - 2].call != 0;
        let open = state.open();
        if current.is(b"=") && (is_loop || current.nesting == 0) && open.variable == 0 {
            let mut position = column;
            for one in self.tokens[..at].iter().rev() {
                if position < one.width {
                    break;
                }
                position -= one.width;
                if one.spaces != 0 {
                    break;
                }
            }
            open.variable = position;
        }
        let start = column + current.spaces;
        if self.style.aligns_after_open && previous.opens() {
            open.indent = start;
        }
        if open.avoids_packing && previous.is(b",") {
            open.is_stuck = true;
        }
        if current.is_member() && previous.closes() {
            let length: usize = previous.pair.map_or(0, |pair| {
                let inside = self.tokens[pair + 1..at].iter();
                inside.map(|one| one.spaces + one.width).sum()
            });
            if previous.is(b")") && length > 10 {
                open.is_stuck = true;
            }
        }
        let level = previous.level();
        let is_operand = previous.is_binary()
            || previous.is(b",")
            || previous.is_conditional && previous.is(b":");
        if is_operand && level != level::ASSIGNMENT && level != level::RELATIONAL {
            let is_before = previous.must_break
                || previous.is(b"<<")
                || previous.is_conditional && self.style.breaks_before_ternary;
            let has_two = previous.number == 0
                && previous.next_operator.is_none()
                && !previous.is_conditional;
            if !is_before && !(has_two && self.style.aligns_operands)
                || is_before && !open.is_operator_wrapped
            {
                open.is_stuck_in_operand = true;
            }
        }
        state.column = start;
        let open = state.open();
        let before = at.checked_sub(2).map(|at| &self.tokens[at]);
        if previous.is(b"(") && before.is_some_and(|one| one.is(b"for") || one.is(b"if")) {
            open.last_space = start;
            open.nested_block = start;
        } else if previous.is(b",") && previous.kind == Kind::Symbol {
            open.last_space = start;
        } else if previous.is_binary() || previous.is_conditional {
            let is_simple =
                previous.is(b"<<") && previous.number == 0 && previous.next_operator.is_none();
            if level != level::ASSIGNMENT && !is_simple || current.starts_binary {
                open.last_space = start;
            }
        } else if previous.opens()
            && let Some(close) = previous.pair
            && self.tokens.get(close + 1).is_some_and(Token::is_member)
            && count > 1
            && !has_outer_call
        {
            open.last_space = start;
        }
    }

    /// `addTokenOnNewLine`
    fn add_on_new_line(&self, state: &mut State) -> usize {
        let at = state.next;
        let (current, previous) = (&self.tokens[at], &self.tokens[at - 1]);
        let mut cost = current.cost;
        let column = self.new_column(state);
        let old = state.column;
        let open = state.open();
        if !open.has_break {
            cost += 15;
        }
        open.has_break = true;
        if current.is(b"<<")
            && open.first_shift == 0
            && (old <= self.style.columns / 3 || open.breaks_before_parameter)
        {
            cost += self.style.cost_of_first_shift;
        }
        state.column = column;
        let open = state.open();
        open.nested_block = column;
        if current.is_member() && open.call == 0 {
            open.call = column;
        }
        let is_next = previous.kind == Kind::Symbol && matches!(previous.text, b"," | b";");
        if is_next && !open.avoids_packing || previous.is_binary() {
            open.breaks_before_parameter = false;
        }
        if current.is(b"?") || previous.is(b"?") {
            open.breaks_before_parameter = true;
        }
        if current.is_binary() && current.can_break {
            open.breaks_before_parameter = false;
        }
        open.last_space = column + if current.is(b"<<") { 3 } else { 0 };
        (state.start_level, state.lowest_level) = (current.nesting, current.nesting);
        // What is around has a break too.
        let count = state.opens.len();
        for open in &mut state.opens[..count - 1] {
            open.breaks_before_parameter = true;
        }
        let open = state.open();
        let is_colon = previous.kind == Kind::Symbol && previous.is(b":");
        if !is_next
            && !is_colon
            && !previous.is_binary()
            && !current.is_binary()
            && !previous.opens()
        {
            open.breaks_before_parameter = true;
        }
        if previous.is(b"{") {
            open.breaks_before_close = true;
        }
        if open.avoids_packing {
            let is_first = matches!(previous.text, b"(" | b"{") || previous.is_binary();
            let is_refused = match self.line.is_declaration {
                true => !self.style.allows_all_parameters,
                false => !self.style.allows_all_arguments,
            };
            if !is_first || is_refused {
                open.breaks_before_parameter = true;
            }
        }
        cost
    }

    /// The column of the next token, if it starts a line: `getNewLineColumn`.
    fn new_column(&self, state: &State) -> usize {
        let at = state.next;
        let (current, previous) = (&self.tokens[at], &self.tokens[at - 1]);
        let open = state.opens.last().expect("the line itself is never closed");
        let continuation = self.style.continuation;
        let indent = open.last_space.max(open.indent) + continuation;
        let outer = state.opens.len().checked_sub(2).map(|at| &state.opens[at]);
        if current.is(b"}")
            && let Some(outer) = outer
        {
            return match !self.style.has_tight_lists && current.nesting == 0 {
                true => outer.nested_block,
                false => outer.last_space,
            };
        }
        if current.kind == Kind::Text && state.string != 0 {
            return state.string - 1;
        }
        if current.is(b"<<") && current.is_binary() && open.first_shift != 0 {
            return open.first_shift;
        }
        if current.is_member() {
            return if open.call == 0 { indent } else { open.call };
        }
        if open.question != 0
            && (current.is(b":") && current.is_conditional || previous.is_conditional)
        {
            let is_chained = |at: usize| {
                let starts = self.tokens.get(at).and_then(|one| one.starts.last());
                starts == Some(&level::CONDITIONAL)
            };
            if current.is(b":") && is_chained(at + 1) || previous.is(b":") && is_chained(at) {
                let less = if self.style.aligns_operands {
                    continuation
                } else {
                    0
                };
                return open.indent.saturating_sub(less);
            }
            return open.question;
        }
        if previous.is(b",") && open.variable != 0 {
            return open.variable;
        }
        if current.name == Name::Function && !self.style.indents_function_names {
            return open.last_space.max(open.indent);
        }
        if current.is(b"[") && current.kind == Kind::Symbol {
            return if open.subscripts == 0 {
                indent
            } else {
                open.subscripts
            };
        }
        if current.name == Name::Variable || previous.is(b"=") && previous.is_binary() {
            return indent;
        }
        if previous.is(b")") && !current.is_binary() && !current.is(b":") {
            return indent;
        }
        if open.indent == self.line.column && !previous.is(b"}") && !self.line.is_row {
            return open.indent + continuation;
        }
        open.indent
    }

    /// `moveStateToNextToken`. Gives the cost of what is after the limit.
    fn follow(&self, state: &mut State, breaks: bool) -> usize {
        let at = state.next;
        let current = &self.tokens[at];
        let previous = at.checked_sub(1).map(|at| &self.tokens[at]);
        let column = state.column;
        let nesting = current.nesting;
        let open = state.open();
        if current.is_binary() || current.is(b",") {
            open.is_stuck_in_operand = false;
        }
        if current.is(b"[") && current.kind == Kind::Symbol && open.subscripts == 0 {
            open.subscripts = column;
        }
        let is_question = match self.style.breaks_before_ternary {
            true => current.is_conditional && current.is(b"?"),
            false => {
                let is_after = previous.is_some_and(|one| one.is_conditional && one.is(b"?"));
                is_after && !current.is(b":")
            }
        };
        if is_question {
            open.question = column;
        }
        if current.is(b"<<") && current.is_binary() && open.first_shift == 0 {
            open.first_shift = column;
        }
        if current.is_member() {
            open.function = if current.next_operator.is_none() {
                0
            } else {
                column
            };
        }
        if current.is_binary() || current.is_conditional {
            open.is_operator_wrapped = breaks;
            if breaks {
                open.nested_block = column + current.width + 1;
            }
        }
        if !current.opens() && !current.closes() && current.role != Role::Pointer {
            state.lowest_level = state.lowest_level.min(nesting);
        }
        self.start_expressions(state, at);
        if current.closes() && state.opens.len() > 1 {
            state.opens.pop();
            let next = self.tokens.get(at + 1);
            if current.is(b"]") && next.is_some_and(|next| !next.is(b"[")) {
                state.open().subscripts = 0;
            }
        }
        if current.opens() {
            self.open_bracket(state, at);
        }
        for _ in 0..current.ends {
            if state.opens.len() < 2 {
                break;
            }
            let variable = state.open().variable;
            state.opens.pop();
            state.open().variable = variable;
        }
        if current.kind == Kind::Text {
            if state.string == 0 {
                state.string = column + 1;
            }
        } else if current.kind != Kind::Word {
            state.string = 0;
        }
        state.column += current.width;
        state.next += 1;
        state.column.saturating_sub(self.style.columns) * self.style.cost_of_excess
    }

    /// `moveStatePastFakeLParens`
    fn start_expressions(&self, state: &mut State, at: usize) {
        let current = &self.tokens[at];
        let previous = at.checked_sub(1).map(|at| &self.tokens[at]);
        let style = self.style;
        let is_after_return =
            previous.is_some_and(|one| one.is(b"return") && one.kind == Kind::Word);
        let mut skips_first = previous.is_some_and(|one| {
            one.opens()
                || one.is(b";")
                || is_after_return
                || one.level() == level::ASSIGNMENT && style.aligns_operands
        });
        let column = state.column;
        for &level in current.starts.iter().rev() {
            let outer = state.open().clone();
            let mut new = Open {
                has_break: false,
                is_chained: false,
                is_operator_wrapped: true,
                is_stuck: outer.is_stuck || outer.is_stuck_in_operand,
                ..outer.clone()
            };
            if level > level::COMMA {
                new.avoids_packing = false;
            }
            if (style.aligns_operands || level < level::ASSIGNMENT)
                && (!is_after_return || level > 0)
                && (style.aligns_after_open || level != level::COMMA || current.nesting == 0)
            {
                new.indent = column.max(new.indent).max(outer.last_space);
            }
            if level > level::UNKNOWN {
                new.last_space = new.last_space.max(column);
            }
            if level != level::CONDITIONAL && current.role != Role::Unary && style.aligns_after_open
            {
                new.function = column;
            }
            let is_after_colon = previous.is_some_and(|one| one.is_conditional && one.is(b":"));
            if level == level::CONDITIONAL && is_after_colon {
                new.is_chained = true;
            } else if level == level::CONDITIONAL || !skips_first && level > level::ASSIGNMENT {
                new.indent += style.continuation;
            }
            if previous.is_some_and(|one| !one.opens()) || level != level::COMMA {
                new.breaks_before_parameter = false;
            }
            state.opens.push(new);
            skips_first = false;
        }
    }

    /// `moveStatePastScopeOpener`
    fn open_bracket(&self, state: &mut State, at: usize) {
        let current = &self.tokens[at];
        let style = self.style;
        let column = state.column;
        let outer = state.open().clone();
        let mut nested_block = outer.function.max(outer.nested_block);
        let mut new = if current.is(b"{") {
            let indent = match !style.has_tight_lists && current.nesting == 0 {
                true => style.indent + column.min(outer.nested_block),
                false => outer.last_space + style.continuation,
            };
            let mut new = Open::new(indent, outer.last_space);
            let next = self.tokens.get(at + 1);
            let is_designated = next.is_some_and(|next| next.is(b".") || next.is(b"["));
            new.avoids_packing = is_designated || !style.packs_arguments;
            if current.parameters > 1 {
                nested_block = nested_block.max(column + 1);
            }
            new
        } else {
            let indent = style.continuation + outer.last_space.max(outer.function);
            let mut new = Open::new(indent, outer.last_space);
            new.avoids_packing = match self.line.is_declaration {
                true => !style.packs_parameters,
                false => !style.packs_arguments,
            };
            new
        };
        new.nested_block = nested_block;
        new.is_stuck = outer.is_stuck || outer.is_stuck_in_operand;
        state.opens.push(new);
    }
}
