//! Where each piece goes: the start of the lines, and the spaces between the others.
//!
//! What isn't understood stays as it is. The lines are not cut nor joined, except for the braces.

use super::pieces::{Kind, Piece, Pieces, Role, column_after, is_assignment, strength};
use super::style::{BeforeParens, Pointers, Style, Tabs};

/// What is before a piece.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gap {
    /// The spaces of the file.
    Keep,
    Spaces(usize),
    /// A number of line ends, then the column, and the part of it that is the indentation. The rest aligns something.
    Line(usize, usize, usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BlockKind {
    /// Outside of the functions.
    Outside,
    Code,
    Switch,
    /// `struct a {`
    Fields,
    /// `enum a {`
    Values,
}

/// What a statement without braces depends on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Control {
    If,
    Else,
    Do,
    Switch,
    /// `for`, `while`, and the macros that are like them.
    Other,
}

/// Where the parts of an expression start: their column, and the operator before each one.
#[derive(Clone, Debug)]
struct Operands {
    list: Vec<(u8, usize)>,
    /// The operator before the next piece.
    next: Option<u8>,
}

#[derive(Clone, Debug)]
struct Open {
    /// After the bracket.
    column: usize,
    /// The start of the line, for what is on the next ones when nothing comes after the bracket.
    base: usize,
    has_text: bool,
    is_list: bool,
    operands: Operands,
    text: Option<usize>,
    questions: usize,
}

#[derive(Clone, Debug)]
struct Statement {
    column: usize,
    /// How far its first line moved.
    shift: isize,
    /// The column of its first line in the file.
    old: usize,
    first: usize,
    kind: Option<BlockKind>,
    has_value: bool,
    operands: Operands,
    text: Option<usize>,
    questions: usize,
    opens: Vec<Open>,
    controls: Vec<Control>,
    header: Option<Control>,
    is_case: bool,
}

#[derive(Clone, Debug)]
struct Block {
    kind: BlockKind,
    own: usize,
    inside: usize,
    /// The statement that contains it.
    outer: Statement,
}

#[derive(Clone, Debug)]
struct State {
    blocks: Vec<Block>,
    statement: Statement,
    is_start: bool,
    /// The controls of the statement that just ended, for an `else`.
    closed: Vec<Control>,
}

impl Operands {
    fn new() -> Self {
        Self {
            list: Vec::new(),
            next: Some(0),
        }
    }

    fn place(&mut self, column: usize) {
        if let Some(operator) = self.next.take() {
            self.list.push((operator, column));
        }
    }

    fn operator(&mut self, strength: u8) {
        self.list.retain(|(operator, _)| *operator < strength);
        self.next = Some(strength);
    }

    fn column(&self) -> Option<usize> {
        self.list.last().map(|(_, column)| *column)
    }
}

impl Statement {
    fn new() -> Self {
        Self {
            column: 0,
            shift: 0,
            old: 0,
            first: 0,
            kind: None,
            has_value: false,
            operands: Operands {
                list: Vec::new(),
                next: None,
            },
            text: None,
            questions: 0,
            opens: Vec::new(),
            controls: Vec::new(),
            header: None,
            is_case: false,
        }
    }

    fn operands(&mut self) -> &mut Operands {
        match self.opens.last_mut() {
            Some(open) => &mut open.operands,
            None => &mut self.operands,
        }
    }

    fn questions(&mut self) -> &mut usize {
        match self.opens.last_mut() {
            Some(open) => &mut open.questions,
            None => &mut self.questions,
        }
    }
}

pub struct Layout<'p, 't> {
    pieces: &'p Pieces<'t>,
    style: &'p Style,
    pointers: Pointers,
    state: State,
    /// For each `#if` that is open: the state before it, and the one at the end of its first side.
    sides: Vec<(State, Option<State>)>,
    /// The column after the last piece.
    column: usize,
    /// The column of the current line.
    line: usize,
    /// The current piece starts a line.
    is_first: bool,
    /// The end of an `asm(...)`: nothing changes before.
    raw_until: usize,
}

impl<'p, 't> Layout<'p, 't> {
    pub fn new(pieces: &'p Pieces<'t>, style: &'p Style) -> Self {
        let state = State {
            blocks: vec![Block {
                kind: BlockKind::Outside,
                own: 0,
                inside: 0,
                outer: Statement::new(),
            }],
            statement: Statement::new(),
            is_start: true,
            closed: Vec::new(),
        };
        Self {
            pointers: style.pointers.unwrap_or_else(|| usual_pointers(pieces)),
            pieces,
            style,
            state,
            sides: Vec::new(),
            column: 0,
            line: 0,
            is_first: true,
            raw_until: 0,
        }
    }

    /// What is before each piece.
    pub fn run(mut self) -> Vec<Gap> {
        let mut is_off = false;
        let count = self.pieces.list.len();
        let mut found = Vec::with_capacity(count);
        for at in 0..count {
            let piece = &self.pieces.list[at];
            let text = self.pieces.get(at);
            let is_comment = piece.kind == Kind::Comment;
            let says =
                |word: &[u8]| is_comment && text.windows(word.len()).any(|part| part == word);
            is_off &= !says(b"clang-format on");
            let gap = match self.gap(at) {
                _ if is_off || at < self.raw_until => Gap::Keep,
                gap => gap,
            };
            is_off |= says(b"clang-format off");
            let start = match gap {
                Gap::Keep if piece.breaks > 0 => piece.column,
                Gap::Keep => self.column + piece.column - self.end_of_last(at),
                Gap::Spaces(count) => self.column + count,
                Gap::Line(_, column, _) => column,
            };
            self.is_first = at == 0
                || piece.breaks > 0 && !matches!(gap, Gap::Spaces(_))
                || matches!(gap, Gap::Line(..));
            if self.is_first {
                self.line = start;
            }
            self.column = column_after(self.pieces.get(at), start, self.style.tab);
            self.follow(at, start);
            found.push(gap);
        }
        found
    }

    fn end_of_last(&self, at: usize) -> usize {
        let Some(last) = at.checked_sub(1) else {
            return 0;
        };
        column_after(
            self.pieces.get(last),
            self.pieces.list[last].column,
            self.style.tab,
        )
    }

    fn block(&self) -> &Block {
        self.state
            .blocks
            .last()
            .expect("the outside is never closed")
    }

    fn piece(&self, at: usize) -> &'p Piece {
        &self.pieces.list[at]
    }

    fn text(&self, at: usize) -> &'t [u8] {
        self.pieces.get(at)
    }

    // What is before a piece.

    fn gap(&self, at: usize) -> Gap {
        let piece = self.piece(at);
        let Some(last) = at.checked_sub(1) else {
            return match piece.kind {
                Kind::Directive => Gap::Keep,
                _ => Gap::Line(piece.breaks, 0, 0),
            };
        };
        // A backslash between two pieces.
        let between = &self.pieces.text[self.piece(last).range.end..piece.range.start];
        if !between.iter().all(u8::is_ascii_whitespace) {
            return Gap::Keep;
        }
        let breaks = self.breaks(at, last);
        if breaks == 0 {
            return self.spaces(at, last).map_or(Gap::Keep, Gap::Spaces);
        }
        if piece.kind == Kind::Directive {
            let is_alone = self.style.indents_directives;
            return match is_alone {
                true if breaks == piece.breaks => Gap::Keep,
                true => Gap::Line(breaks, piece.column, 0),
                false => Gap::Line(breaks, 0, 0),
            };
        }
        let statement = &self.state.statement;
        let kept = |column: usize| (column as isize + statement.shift).max(0) as usize;
        let (column, indent) = match self.start(at) {
            Some(column) => (column, column),
            None => match self.continued(at, last) {
                Some(column) if !self.is_too_long(at, column) => (column, statement.column),
                _ => (kept(piece.column), statement.column),
            },
        };
        Gap::Line(breaks, column, indent.min(column))
    }

    /// Whether a line would be longer than the limit, when it isn't in the file.
    fn is_too_long(&self, at: usize, column: usize) -> bool {
        let limit = self.style.columns;
        let next = (at + 1..self.pieces.list.len()).find(|&next| self.piece(next).breaks > 0);
        let end = self.end_of_last(next.unwrap_or(self.pieces.list.len()));
        let old = self.piece(at).column;
        limit > 0 && column > old && end + column > limit + old
    }

    /// How many line ends there must be.
    fn breaks(&self, at: usize, last: usize) -> usize {
        let piece = self.piece(at);
        let mut breaks = piece.breaks;
        let is_code = |at: usize| !matches!(self.piece(at).kind, Kind::Comment | Kind::Directive);
        if is_code(at)
            && is_code(last)
            && let Some(wants_line) = self.brace_line(at, last)
        {
            breaks = match wants_line {
                true => breaks.max(1),
                false => 0,
            };
        }
        let mut most = self.style.most_empty_lines + 1;
        // Alone on its line.
        let is_end = |at: usize| match self.text(at) {
            b"else" => self.style.braces.before_else,
            _ => self.pieces.list.get(at).is_none_or(|next| next.breaks > 0),
        };
        let is_alone = is_end(at + 1) || self.text(at + 1) == b";" && is_end(at + 2);
        let is_block_end =
            self.text(at) == b"}" && is_alone && self.state.statement.opens.is_empty();
        let is_block_start =
            self.text(last) == b"{" && self.state.is_start && !self.style.keeps_first_empty_lines;
        if is_block_end || is_block_start && piece.kind != Kind::Directive {
            most = 1;
        }
        breaks.min(most)
    }

    /// Whether a brace, or what comes after it, starts a line. `None` when it stays as it is.
    fn brace_line(&self, at: usize, last: usize) -> Option<bool> {
        let braces = &self.style.braces;
        let statement = &self.state.statement;
        match self.text(at) {
            b"{" => {
                if self.is_list(at) || !statement.opens.is_empty() {
                    return None;
                }
                // `{ return 1; }` on one line stays there.
                let close = self.piece(at).pair?;
                let is_long = self.pieces.list[at + 1..=close]
                    .iter()
                    .any(|one| one.breaks > 0);
                let wants_line = match statement.kind {
                    Some(BlockKind::Fields) => match self.text(statement.first) {
                        b"union" => braces.after_union,
                        _ => braces.after_struct,
                    },
                    Some(BlockKind::Values) => braces.after_enum,
                    Some(BlockKind::Outside) => braces.after_extern,
                    _ if !statement.controls.is_empty() => braces.after_control,
                    _ if self.state.is_start => {
                        let is_after_case = self.text(last) == b":";
                        return is_after_case
                            .then_some(braces.after_case)
                            .filter(|_| is_long);
                    }
                    _ if self.block().kind == BlockKind::Outside => braces.after_function,
                    // `for_each(a) {`
                    _ => braces.after_control,
                };
                (is_long || !wants_line).then_some(wants_line)
            }
            b"else" if self.text(last) == b"}" => Some(braces.before_else),
            b"while"
                if self.text(last) == b"}" && self.state.closed.last() == Some(&Control::Do) =>
            {
                Some(braces.before_while)
            }
            _ => None,
        }
    }

    /// The column of what starts a statement.
    fn start(&self, at: usize) -> Option<usize> {
        let (style, state, block) = (self.style, &self.state, self.block());
        let text = self.text(at);
        let statement = &state.statement;
        if text == b"}" && statement.opens.is_empty() {
            return Some(block.own);
        }
        if text == b"{" && statement.opens.is_empty() && !self.is_list(at) {
            return Some(self.owner());
        }
        if !state.is_start {
            return None;
        }
        if block.kind == BlockKind::Switch && statement.controls.is_empty() {
            let case = block.inside - style.indent;
            if matches!(text, b"case" | b"default") {
                return Some(case);
            }
            // What it is about comes after it.
            if self.piece(at).kind == Kind::Comment
                && let Some(next) = self.pieces.after(at)
                && matches!(self.text(next), b"case" | b"default")
                && self.piece(next).column >= self.piece(at).column
            {
                return Some(case);
            }
        }
        if self.is_label(at) {
            return Some(match style.indents_labels {
                true => block.inside.saturating_sub(style.indent),
                false => 0,
            });
        }
        let mut controls = statement.controls.len();
        if text == b"else" {
            controls = self.controls_before_else().len();
        }
        Some(block.inside + controls * style.indent)
    }

    /// The column of the statement that a block belongs to.
    fn owner(&self) -> usize {
        let statement = &self.state.statement;
        match statement.controls.len() {
            0 if self.state.is_start => match self.state.statement.is_case {
                true if self.is_after_case() => {
                    self.block().inside.saturating_sub(self.style.indent)
                }
                _ => self.block().inside,
            },
            0 => statement.column,
            count => self.block().inside + (count - 1) * self.style.indent,
        }
    }

    fn is_after_case(&self) -> bool {
        matches!(self.text(self.state.statement.first), b"case" | b"default")
    }

    /// The controls that an `else` leaves open.
    fn controls_before_else(&self) -> &[Control] {
        let closed = &self.state.closed;
        let last = closed.iter().rposition(|control| *control == Control::If);
        &closed[..last.unwrap_or(0)]
    }

    fn is_label(&self, at: usize) -> bool {
        let is_code = matches!(self.block().kind, BlockKind::Code | BlockKind::Switch);
        is_code
            && self.pieces.is_word(at)
            && !matches!(self.text(at), b"default" | b"case")
            && self
                .pieces
                .after(at)
                .is_some_and(|next| self.text(next) == b":")
    }

    /// The column of a line that continues a statement. `None` when it moves with the first one.
    fn continued(&self, at: usize, last: usize) -> Option<usize> {
        let (style, statement) = (self.style, &self.state.statement);
        let text = self.text(at);
        let last_code = self.pieces.before(at)?;
        let before = self.text(last_code);
        let open = statement.opens.last();
        let operands = open.map_or(&statement.operands, |open| &open.operands);
        if self.piece(last).kind == Kind::Directive
            || self.piece(at).kind == Kind::Comment && open.is_none()
        {
            return None;
        }
        if let Some(open) = open {
            if matches!(text, b")" | b"]") {
                return None;
            }
            if text == b"}" {
                return (!open.has_text).then_some(open.base);
            }
        }
        // `"a"`, then `"b"` below.
        let string = open.map_or(statement.text, |open| open.text);
        if self.piece(at).kind == Kind::Text && self.piece(last_code).kind == Kind::Text {
            return string.filter(|_| style.aligns_operands);
        }
        if text == b"{" {
            return None;
        }
        let is_operator =
            |at: usize| self.piece(at).role == Role::Binary && !is_assignment(self.text(at));
        let mut in_list = open.is_some_and(|open| open.is_list);
        if is_operator(last_code) || is_operator(at) {
            // The operator can be on the next line.
            let mut operands = operands.clone();
            if is_operator(at) {
                operands.operator(strength(text)?);
            }
            if style.aligns_operands {
                return operands.column();
            }
            in_list = false;
        }
        if before == b":" || before == b"?" || matches!(text, b":" | b"?") {
            return None;
        }
        if is_assignment(before) {
            return match open {
                None => Some(statement.column + style.continuation),
                Some(_) => None,
            };
        }
        let open = open?;
        if in_list {
            if !matches!(before, b"," | b"{") {
                return None;
            }
            let inside = match style.has_tight_lists {
                true => style.continuation,
                false => style.indent,
            };
            return Some(match open.has_text {
                true => open.column,
                false => open.base + inside,
            });
        }
        if open.has_text && style.aligns_after_open {
            return Some(open.column);
        }
        // Inside several ones, `clang-format` has other rules.
        let is_first = statement.opens.len() == 1;
        is_first.then_some(open.base + style.continuation)
    }

    /// Whether a brace starts a list of values, and not a block.
    fn is_list(&self, at: usize) -> bool {
        let statement = &self.state.statement;
        if let Some(open) = statement.opens.last() {
            // `({ a; b; })`
            let is_block = self
                .pieces
                .before(at)
                .is_some_and(|before| self.text(before) == b"(");
            return open.is_list || !is_block;
        }
        statement.has_value && !self.state.is_start
    }

    // After a piece.

    fn follow(&mut self, at: usize, start: usize) {
        let piece = self.piece(at);
        match piece.kind {
            Kind::Comment => return,
            Kind::Directive => return self.directive(at),
            _ => {}
        }
        let text = self.text(at);
        if self.state.is_start && text != b"}" {
            self.begin(at, start);
        }
        let statement = &mut self.state.statement;
        if piece.kind == Kind::Text {
            let string = match statement.opens.last_mut() {
                Some(open) => &mut open.text,
                None => &mut statement.text,
            };
            string.get_or_insert(start);
        } else {
            match statement.opens.last_mut() {
                Some(open) => open.text = None,
                None => statement.text = None,
            }
        }
        statement.operands().place(start);
        match piece.kind {
            Kind::Word => self.word(at),
            Kind::Symbol => self.symbol(at),
            _ => {}
        }
        self.end_macro(at);
    }

    fn begin(&mut self, at: usize, start: usize) {
        let text = self.text(at);
        let piece = self.piece(at);
        let state = &mut self.state;
        let mut controls = std::mem::take(&mut state.statement.controls);
        if text == b"else" {
            let last = state
                .closed
                .iter()
                .rposition(|control| *control == Control::If);
            controls = state.closed[..last.unwrap_or(0)].to_vec();
        }
        let is_first = self.is_first;
        let old = if is_first {
            piece.column
        } else {
            state.statement.old
        };
        let shift = if is_first {
            start as isize - piece.column as isize
        } else {
            state.statement.shift
        };
        state.statement = Statement {
            column: start,
            old,
            shift,
            first: at,
            controls,
            ..Statement::new()
        };
        state.is_start = false;
    }

    fn word(&mut self, at: usize) {
        let text = self.text(at);
        let is_first = self.state.statement.first == at;
        let is_after_else = self.text(at.wrapping_sub(1)) == b"else";
        let next = self.pieces.after(at);
        let is_before_text = next.is_some_and(|next| self.piece(next).kind == Kind::Text);
        let statement = &mut self.state.statement;
        if !statement.opens.is_empty() {
            return;
        }
        let is_loop = |name: &[u8]| {
            let name = String::from_utf8_lossy(name);
            self.style.loops.contains(&*name) || self.style.conditions.contains(&*name)
        };
        match text {
            b"if" => {
                // `else if` is one step, not two.
                if is_after_else {
                    statement.controls.pop();
                }
                statement.header = Some(Control::If);
            }
            b"for" => statement.header = Some(Control::Other),
            b"switch" => statement.header = Some(Control::Switch),
            b"while" => {
                let is_end = self.state.closed.last() == Some(&Control::Do) && is_first;
                statement.header = (!is_end).then_some(Control::Other);
            }
            b"else" => self.control(Control::Else),
            b"do" => self.control(Control::Do),
            b"case" | b"default" if is_first => statement.is_case = true,
            b"struct" | b"union" if !statement.has_value => {
                statement.kind = Some(BlockKind::Fields)
            }
            b"enum" if !statement.has_value => statement.kind = Some(BlockKind::Values),
            b"extern" if is_before_text => {
                statement.kind = Some(BlockKind::Outside);
            }
            b"return" => {
                statement.has_value = true;
                statement.operands = Operands::new();
            }
            b"asm" | b"__asm__" | b"__asm" | b"asm_volatile_goto" => {
                let mut next = at + 1;
                while self.pieces.is_word(next) {
                    next += 1;
                }
                self.raw_until = self
                    .pieces
                    .list
                    .get(next)
                    .and_then(|open| open.pair)
                    .map_or(self.raw_until, |close| close + 1);
            }
            name if is_first && is_loop(name) => statement.header = Some(Control::Other),
            _ => {}
        }
        if is_first && self.is_label(at) {
            self.state.statement.is_case = true;
        }
    }

    /// The next statement depends on this one.
    fn control(&mut self, control: Control) {
        let statement = &mut self.state.statement;
        statement.controls.push(control);
        statement.header = None;
        self.state.is_start = true;
    }

    fn symbol(&mut self, at: usize) {
        let piece = self.piece(at);
        let text = self.text(at);
        let has_text = self
            .pieces
            .list
            .get(at + 1)
            .is_some_and(|next| next.breaks == 0);
        let column = self.column;
        match text {
            b"(" | b"[" => {
                let statement = &mut self.state.statement;
                // `struct a *f(void) {`
                let is_attribute = at > 0
                    && matches!(
                        self.pieces.get(at - 1),
                        b"__attribute__" | b"__aligned" | b"__packed" | b"__declspec" | b"alignas"
                    );
                if statement.opens.is_empty() && !is_attribute {
                    statement.kind = None;
                }
                let base = self.base();
                self.state.statement.opens.push(Open {
                    column,
                    base,
                    has_text,
                    is_list: false,
                    operands: Operands::new(),
                    text: None,
                    questions: 0,
                });
            }
            b")" | b"]" => {
                let statement = &mut self.state.statement;
                statement.opens.pop();
                if text == b")"
                    && statement.opens.is_empty()
                    && let Some(control) = statement.header
                {
                    self.control(control);
                }
            }
            b"{" => self.open_brace(at, has_text),
            b"}" => self.close_brace(at),
            b";" => {
                // `for (a; b; c)`
                match self.state.statement.opens.is_empty() {
                    true => self.end_statement(),
                    false => *self.state.statement.operands() = Operands::new(),
                }
            }
            b"," => {
                let is_value = self.block().kind == BlockKind::Values;
                if is_value && self.state.statement.opens.is_empty() {
                    return self.end_statement();
                }
                *self.state.statement.operands() = Operands::new();
            }
            b"?" => {
                *self.state.statement.questions() += 1;
                *self.state.statement.operands() = Operands::new();
            }
            b":" => {
                let statement = &mut self.state.statement;
                if *statement.questions() > 0 {
                    *statement.questions() -= 1;
                    *statement.operands() = Operands::new();
                } else if statement.is_case && statement.opens.is_empty() {
                    self.state.is_start = true;
                }
            }
            _ if is_assignment(text) => {
                let statement = &mut self.state.statement;
                if statement.opens.is_empty() {
                    statement.has_value = true;
                }
                *statement.operands() = Operands::new();
            }
            _ if piece.role == Role::Binary => {
                if let Some(strength) = strength(text) {
                    self.state.statement.operands().operator(strength);
                }
            }
            _ => {}
        }
    }

    /// The column from which the lines after an open bracket are moved.
    fn base(&self) -> usize {
        let statement = &self.state.statement;
        let mut lists = statement.opens.iter().filter(|open| open.is_list);
        match lists.next_back() {
            Some(_) => self.line,
            None => statement.column,
        }
    }

    fn open_brace(&mut self, at: usize, has_text: bool) {
        // `begin` was called: a block that is alone is its own statement.
        let is_alone = self.state.statement.first == at;
        let is_list = !is_alone && self.is_list(at);
        if is_list {
            let base = self.line;
            // Without a tight list, there is a space after the brace.
            let column = self.column + usize::from(!self.style.has_tight_lists);
            self.state.statement.opens.push(Open {
                column,
                base,
                has_text,
                is_list: true,
                operands: Operands::new(),
                text: None,
                questions: 0,
            });
            return;
        }
        let statement = &self.state.statement;
        let is_switch = statement.controls.last() == Some(&Control::Switch);
        let own = match (is_alone, statement.controls.len()) {
            // In the middle of an expression: `({`.
            _ if !statement.opens.is_empty() => self.line,
            (true, 0) => match self.line_of_case(at) {
                Some(column) => column,
                None => statement.column,
            },
            (_, 0) => statement.column,
            (_, count) => self.block().inside + (count - 1) * self.style.indent,
        };
        let kind = match statement.kind {
            Some(kind) => kind,
            None if is_switch => BlockKind::Switch,
            None => BlockKind::Code,
        };
        let inside = match kind {
            BlockKind::Outside => own,
            BlockKind::Switch if self.style.indents_case => own + 2 * self.style.indent,
            _ => own + self.style.indent,
        };
        let outer = std::mem::replace(&mut self.state.statement, Statement::new());
        self.state.blocks.push(Block {
            kind,
            own,
            inside,
            outer,
        });
        self.state.is_start = true;
        self.state.closed = Vec::new();
    }

    /// `case 1: {`: the column of the `case`.
    fn line_of_case(&self, at: usize) -> Option<usize> {
        let before = self.pieces.before(at)?;
        (self.text(before) == b":" && !self.is_first).then_some(self.line)
    }

    fn close_brace(&mut self, at: usize) {
        let statement = &mut self.state.statement;
        if let Some(open) = statement.opens.last() {
            let is_list = open.is_list;
            if is_list {
                statement.opens.pop();
            }
            return;
        }
        if self.state.blocks.len() < 2 {
            self.state.is_start = true;
            return;
        }
        let Some(block) = self.state.blocks.pop() else {
            return;
        };
        self.state.statement = block.outer;
        let statement = &mut self.state.statement;
        let is_in_value = !statement.opens.is_empty();
        let goes_on = matches!(block.kind, BlockKind::Fields | BlockKind::Values);
        self.state.is_start = false;
        if is_in_value || goes_on {
            // `} a, b;`
            statement.kind = None;
            let next = self.pieces.after(at);
            let has_value = next.is_some_and(|next| self.text(next) == b"=");
            self.state.statement.has_value |= goes_on && has_value;
            return;
        }
        self.end_statement();
    }

    fn end_statement(&mut self) {
        let statement = std::mem::replace(&mut self.state.statement, Statement::new());
        self.state.closed = statement.controls;
        self.state.statement.old = statement.old;
        self.state.statement.shift = statement.shift;
        self.state.is_start = true;
    }

    /// `MODULE_LICENSE("GPL")` without anything after it: the next line is another statement.
    fn end_macro(&mut self, at: usize) {
        let state = &self.state;
        let statement = &state.statement;
        if state.is_start
            || !statement.opens.is_empty()
            || !statement.controls.is_empty()
            || statement.has_value
        {
            return;
        }
        let Some(next) = self
            .pieces
            .after(at)
            .filter(|&next| self.piece(next).breaks > 0)
        else {
            return;
        };
        let first = statement.first;
        let is_call = self.text(at) == b")" && self.piece(at).pair == Some(first + 1);
        if !(is_call || at == first)
            || !self.pieces.is_word(first)
            || !self.pieces.is_word(next) && self.text(next) != b"}"
        {
            return;
        }
        let name = self.text(first);
        let is_constant = name.len() > 1 && !name.iter().any(u8::is_ascii_lowercase);
        let is_aligned = is_call && self.piece(next).column <= statement.old;
        if is_constant || is_aligned {
            self.end_statement();
        }
    }

    fn directive(&mut self, at: usize) {
        let text = String::from_utf8_lossy(self.text(at));
        let text = text.trim_start_matches('#').trim_start();
        let is = |word: &str| text.starts_with(word);
        if is("if") {
            self.sides.push((self.state.clone(), None));
        } else if is("el") {
            if let Some((before, first)) = self.sides.last_mut() {
                first.get_or_insert_with(|| self.state.clone());
                self.state = before.clone();
            }
        } else if is("endif")
            && let Some((_, Some(first))) = self.sides.pop()
        {
            self.state = first;
        }
    }

    // The spaces inside a line.

    /// `None` when they stay as they are.
    fn spaces(&self, at: usize, last: usize) -> Option<usize> {
        let (piece, before) = (self.piece(at), self.piece(last));
        let style = self.style;
        if piece.kind == Kind::Directive || before.kind == Kind::Directive {
            return None;
        }
        if piece.kind == Kind::Comment {
            let is_last = self
                .pieces
                .list
                .get(at + 1)
                .is_none_or(|next| next.breaks > 0);
            let old = piece.range.start - before.range.end;
            // The setting is only for the comments that start with `//`.
            let count = match self.text(at).starts_with(b"//") {
                true => style.before_comments,
                false => 1,
            };
            return match is_last {
                true if !style.aligns_comments && !style.aligns_lines => Some(count),
                true => (old < count).then_some(count),
                false => None,
            };
        }
        if before.kind == Kind::Comment {
            return None;
        }
        let (left, right) = (self.text(last), self.text(at));
        let statement = &self.state.statement;
        let open = statement.opens.last();
        let in_list = open.is_some_and(|open| open.is_list);
        let old = piece.range.start - before.range.end;
        match (left, right) {
            (_, b";") => return Some(0),
            (_, b",") => return Some(0),
            (b"{", b"}") => {
                let is_code = !in_list && self.state.is_start;
                return Some(usize::from(is_code && style.space_in_empty_block));
            }
            (b"(", b")") | (b"[", b"]") => return Some(0),
            (b"(" | b"[", _) | (_, b")" | b"]") => return (!style.keeps_inside).then_some(0),
            (b"{", _) | (_, b"}") => {
                let is_tight = in_list && style.has_tight_lists;
                return Some(usize::from(!is_tight));
            }
            (b"." | b"->", _) => return Some(0),
            (_, b"->") => return Some(0),
            (_, b".") if !matches!(left, b"," | b"=" | b"&") => return Some(0),
            _ => {}
        }
        if before.role == Role::Unary {
            return match left {
                b"!" => Some(usize::from(style.space_after_not)),
                _ => Some(0),
            };
        }
        if piece.role == Role::After {
            return Some(0);
        }
        if before.role == Role::Cast {
            return match right {
                b"{" => None,
                _ => Some(usize::from(style.space_after_cast)),
            };
        }
        if let Some(count) = self.around_star(at, last) {
            return count;
        }
        if piece.role == Role::Binary || before.role == Role::Binary {
            // `(dev_T)-1` can be a cast, when nothing says what `dev_T` is.
            let close = if piece.role == Role::Binary {
                last
            } else {
                last.saturating_sub(1)
            };
            let is_name =
                self.text(close) == b")" && self.piece(close).pair == close.checked_sub(2);
            if is_name
                && matches!(
                    if piece.role == Role::Binary {
                        right
                    } else {
                        left
                    },
                    b"-" | b"+" | b"*" | b"&"
                )
            {
                return None;
            }
            let is_before = is_assignment(right) && !style.space_before_assignment;
            if style.aligns_lines && is_assignment(right) && old > 1 {
                return None;
            }
            return Some(usize::from(!is_before));
        }
        match right {
            b"[" => {
                return match piece.kind {
                    _ if self.pieces.is_word(last) || matches!(left, b")" | b"]") => {
                        Some(usize::from(style.space_before_square))
                    }
                    _ => Some(1),
                };
            }
            b"(" => return self.before_paren(at, last),
            b":" => return self.before_colon(),
            b"{" => return Some(1),
            _ => {}
        }
        if left == b":" {
            let is_field = self.is_bit_field();
            return Some(usize::from(!is_field || style.bit_field.1));
        }
        if left == b"," && old > 1 && in_list {
            // The columns of a table.
            return None;
        }
        if style.aligns_lines && old > 1 && before.kind == Kind::Word {
            return None;
        }
        match (before.kind, left) {
            (Kind::Word | Kind::Number | Kind::Text, _) => Some(1),
            (_, b"," | b";" | b")" | b"}" | b"]" | b"?" | b":") => Some(1),
            _ => None,
        }
    }

    /// `None` when there is no pointer there.
    fn around_star(&self, at: usize, last: usize) -> Option<Option<usize>> {
        let is_star = |at: usize| self.piece(at).role == Role::Pointer;
        let right = self.text(at);
        match (is_star(last), is_star(at)) {
            (false, false) => None,
            (true, true) => Some(Some(0)),
            (false, true) => {
                if self.text(last) == b"(" {
                    return Some(Some(0));
                }
                // `char *`, alone between parentheses.
                Some(Some(match self.pointers {
                    Pointers::Left => 0,
                    Pointers::Right | Pointers::Middle => 1,
                }))
            }
            // `(*f)(int a)`
            (true, false) if self.text(last.wrapping_sub(1)) == b"(" => Some(Some(0)),
            (true, false) => Some(match self.pointers {
                Pointers::Right => Some(0),
                Pointers::Left | Pointers::Middle => match right {
                    b"(" => None,
                    _ => Some(1),
                },
            }),
        }
    }

    fn before_paren(&self, at: usize, last: usize) -> Option<usize> {
        let left = self.text(last);
        let style = self.style;
        if !self.pieces.is_word(last) {
            return match left {
                b")" | b"]" => Some(0),
                b"," | b";" | b"?" | b":" | b"}" => Some(1),
                _ => None,
            };
        }
        let is_control = matches!(left, b"if" | b"for" | b"while" | b"switch");
        if is_control {
            return Some(usize::from(style.before_parens != BeforeParens::Never));
        }
        if matches!(
            left,
            b"return" | b"case" | b"else" | b"do" | b"goto" | b"in"
        ) {
            return Some(1);
        }
        let name = String::from_utf8_lossy(left);
        if style.loops.contains(&*name) || style.conditions.contains(&*name) {
            return Some(usize::from(matches!(
                style.before_parens,
                BeforeParens::Control | BeforeParens::Always
            )));
        }
        // `int (*f)(int a)`
        let star = self
            .pieces
            .after(at)
            .filter(|&star| self.text(star) == b"*");
        let close = self.piece(at).pair;
        let is_function = star.is_some() && close.is_some_and(|close| self.text(close + 1) == b"(");
        if is_function && (self.piece(last).is_type || self.state.statement.opens.is_empty()) {
            return Some(1);
        }
        if style.before_parens == BeforeParens::Always {
            return None;
        }
        // `asm volatile (`, `__attribute__ ((a))`
        if matches!(left, b"volatile" | b"asm" | b"__asm__" | b"goto" | b"const") {
            return None;
        }
        Some(0)
    }

    fn before_colon(&self) -> Option<usize> {
        let statement = &self.state.statement;
        let questions = statement
            .opens
            .last()
            .map_or(statement.questions, |open| open.questions);
        if questions > 0 {
            return Some(1);
        }
        if !statement.opens.is_empty() {
            return None;
        }
        if statement.is_case {
            return Some(usize::from(self.style.space_before_case_colon));
        }
        match self.block().kind {
            BlockKind::Fields => Some(usize::from(self.style.bit_field.0)),
            _ => None,
        }
    }

    fn is_bit_field(&self) -> bool {
        let statement = &self.state.statement;
        self.block().kind == BlockKind::Fields && statement.opens.is_empty() && !statement.has_value
    }
}

/// What most of the pointers of a file look like.
fn usual_pointers(pieces: &Pieces) -> Pointers {
    let (mut left, mut right) = (0, 0);
    let mut list = pieces
        .list
        .windows(3)
        .filter(|three| three[1].role == Role::Pointer);
    for three in &mut list {
        if three[1].breaks > 0 || three[2].breaks > 0 {
            continue;
        }
        let has_before = three[0].range.end < three[1].range.start;
        let has_after = three[1].range.end < three[2].range.start;
        match (has_before, has_after) {
            (true, false) => right += 1,
            (false, true) => left += 1,
            _ => {}
        }
    }
    match left > right {
        true => Pointers::Left,
        false => Pointers::Right,
    }
}

/// The spaces and the tabs of a column.
pub fn indentation(style: &Style, column: usize, indent: usize) -> String {
    let with_tabs = match style.tabs {
        Tabs::Never => 0,
        Tabs::Indentation => indent,
        Tabs::Always => column,
    };
    let tabs = with_tabs / style.tab;
    "\t".repeat(tabs) + &" ".repeat(column - tabs * style.tab)
}
