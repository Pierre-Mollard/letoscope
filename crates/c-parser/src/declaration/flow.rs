//! The code of a file without its directives, as the different paths that a compiler can follow.

use crate::code::Code;
use crate::condition::Condition;
use crate::directive::{BranchId, DirectiveKind, Directives};

/// Blocks of code. The first one is the file, the others are the sides of each `#if`.
pub(crate) struct Flow {
    blocks: Vec<Block>,
}

struct Block {
    steps: Vec<Step>,
    /// Where the code continues after the block: `None` for the file.
    after: Option<Place>,
    /// The number of the block among the sides of its `#if`.
    side: usize,
    /// Offset of the end of the block.
    end: usize,
    /// There is a semicolon in it, or in the `#if` inside it.
    has_semicolon: bool,
}

pub(crate) enum Step {
    /// The index of a token which is neither a space nor a comment.
    Token(usize),
    If(Fork),
}

/// An `#if` with all its sides.
pub(crate) struct Fork {
    /// Offset of the `#if`.
    pub start: usize,
    pub sides: Vec<Side>,
}

pub(crate) struct Side {
    pub condition: Condition,
    pub block: usize,
    /// There is no code in it, because the file has no `#else`.
    pub is_absent: bool,
}

/// Between two steps of a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Place {
    pub block: usize,
    pub step: usize,
}

impl Flow {
    pub fn new(code: Code, directives: &Directives) -> Self {
        let mut builder = Builder {
            directives,
            blocks: vec![Block::new()],
            current: 0,
            open: Vec::new(),
        };
        builder.blocks[0].steps.reserve(code.tokens.len() / 2);
        let mut next = directives.list.iter().peekable();
        for index in code.significant(0..code.tokens.len()) {
            let start = code.tokens[index].start;
            while let Some(directive) = next.next_if(|directive| directive.end <= start) {
                builder.directive(&directive.kind, directive.start);
            }
            let is_in_directive = next
                .peek()
                .is_some_and(|directive| directive.start <= start);
            if !is_in_directive {
                let block = &mut builder.blocks[builder.current];
                block.steps.push(Step::Token(index));
                block.has_semicolon |= code.is(index, ";");
            }
        }
        for directive in next {
            builder.directive(&directive.kind, directive.start);
        }
        let end = code.source.bytes().len();
        while !builder.open.is_empty() {
            builder.close(end);
        }
        builder.blocks[0].end = end;
        Self {
            blocks: builder.blocks,
        }
    }

    /// What comes at a place, without leaving the block.
    pub fn step(&self, place: Place) -> Option<&Step> {
        self.blocks[place.block].steps.get(place.step)
    }

    pub fn has_semicolon(&self, fork: &Fork) -> bool {
        let mut sides = fork.sides.iter();
        sides.any(|side| self.blocks[side.block].has_semicolon)
    }

    /// Where the block that ends at `place` continues, and which side of the `#if` it was.
    pub fn exit(&self, place: Place) -> Option<(Place, usize)> {
        let block = &self.blocks[place.block];
        block.after.map(|after| (after, block.side))
    }

    /// The next step, after leaving the blocks that end here. `None` at the end of the file.
    pub fn next(&self, mut place: Place) -> Option<(Place, &Step)> {
        loop {
            if let Some(step) = self.step(place) {
                return Some((place, step));
            }
            place = self.exit(place)?.0;
        }
    }

    /// The tokens after a place, taking the first side of each `#if`.
    pub fn first_path(&self, mut place: Place) -> impl Iterator<Item = usize> {
        std::iter::from_fn(move || {
            loop {
                let (here, step) = self.next(place)?;
                match step {
                    Step::Token(index) => {
                        place = here.after();
                        return Some(*index);
                    }
                    Step::If(fork) => place = Place::start_of(fork.sides[0].block),
                }
            }
        })
    }

    /// The end of the file.
    pub fn end(&self) -> Place {
        Place {
            block: 0,
            step: self.blocks[0].steps.len(),
        }
    }

    pub fn block_end(&self, block: usize) -> usize {
        self.blocks[block].end
    }

    /// The sides of the `#if` just before a place.
    pub fn sides_before(&self, place: Place) -> &[Side] {
        match &self.blocks[place.block].steps[place.step - 1] {
            Step::If(fork) => &fork.sides,
            Step::Token(_) => &[],
        }
    }
}

impl Place {
    pub const START: Self = Self { block: 0, step: 0 };

    pub fn start_of(block: usize) -> Self {
        Self { block, step: 0 }
    }

    pub fn after(self) -> Self {
        Self {
            step: self.step + 1,
            ..self
        }
    }
}

impl Block {
    fn new() -> Self {
        Self {
            steps: Vec::new(),
            after: None,
            side: 0,
            end: 0,
            has_semicolon: false,
        }
    }
}

struct Builder<'d> {
    directives: &'d Directives,
    blocks: Vec<Block>,
    current: usize,
    open: Vec<OpenIf>,
}

struct OpenIf {
    start: usize,
    /// The block that contains the `#if`.
    around: usize,
    sides: Vec<OpenSide>,
}

struct OpenSide {
    branch: BranchId,
    block: usize,
    /// It has an `#error`: nothing in it can be compiled.
    is_refused: bool,
}

impl Builder<'_> {
    fn directive(&mut self, kind: &DirectiveKind, start: usize) {
        match kind {
            DirectiveKind::Branch(branch) => self.side(*branch, start),
            DirectiveKind::Endif => self.close(start),
            DirectiveKind::Error => {
                if let Some(side) = self.open.last_mut().and_then(|open| open.sides.last_mut()) {
                    side.is_refused = true;
                }
            }
            _ => {}
        }
    }

    /// Starts one side: the first one of a new `#if`, or the next one of the last `#if`.
    fn side(&mut self, branch: BranchId, start: usize) {
        let previous = self.open.last().and_then(|open| open.sides.last());
        if previous.is_some_and(|side| self.directives.branch(side.branch).content.end == start) {
            self.blocks[self.current].end = start;
        } else {
            self.open.push(OpenIf {
                start,
                around: self.current,
                sides: Vec::new(),
            });
        }
        self.current = self.add_block();
        let open = self.open.last_mut().expect("pushed above if needed");
        open.sides.push(OpenSide {
            branch,
            block: self.current,
            is_refused: false,
        });
    }

    fn add_block(&mut self) -> usize {
        self.blocks.push(Block::new());
        self.blocks.len() - 1
    }

    /// Ends the last `#if`, and adds it to the block around it.
    fn close(&mut self, end: usize) {
        let Some(open) = self.open.pop() else {
            return;
        };
        self.blocks[self.current].end = end;
        self.current = open.around;

        let last = &open.sides[open.sides.len() - 1];
        let absent = Side {
            condition: self.directives.branch(last.branch).otherwise.clone(),
            block: self.add_block(),
            is_absent: true,
        };
        self.blocks[absent.block].end = end;
        let written = open.sides.iter().filter(|side| !side.is_refused);
        let written = written.map(|side| Side {
            condition: self.directives.branch(side.branch).condition.clone(),
            block: side.block,
            is_absent: false,
        });
        let sides: Vec<_> = written
            .chain([absent])
            .filter(|side| is_c(&side.condition))
            .collect();
        // Without code on any side, there is nothing to choose.
        if sides
            .iter()
            .all(|side| self.blocks[side.block].steps.is_empty())
        {
            return;
        }

        let after = Place {
            block: open.around,
            step: self.blocks[open.around].steps.len() + 1,
        };
        for (number, side) in sides.iter().enumerate() {
            let block = &mut self.blocks[side.block];
            block.side = number;
            block.after = Some(after);
            self.blocks[open.around].has_semicolon |= self.blocks[side.block].has_semicolon;
        }
        let fork = Fork {
            start: open.start,
            sides,
        };
        self.blocks[open.around].steps.push(Step::If(fork));
    }
}

/// False for the code that a C compiler never reads.
fn is_c(condition: &Condition) -> bool {
    *condition != Condition::Never
        && !condition.needs_assembler()
        && !condition.needs_defined(&["__cplusplus"])
}
