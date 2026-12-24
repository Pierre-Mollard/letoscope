use crate::code::{Bracket, Code, Shape};
use crate::mark::Mark;

/// Nobody nests more parentheses than this: beyond, the file is not C.
const MAX_DEPTH: usize = 200;

/// A piece of a declaration, as it is read. The numbers are indexes of tokens.
#[derive(Clone, Copy, Debug)]
pub(super) enum Part {
    Token(usize),
    /// The opening and the closing brace. What is between them is not read here.
    Braces(usize, usize),
}

/// The same pieces, once the parentheses are grouped.
#[derive(Clone, Debug)]
pub(super) enum Node {
    Word(usize),
    /// A symbol, a number or a string.
    Other(usize),
    Round(usize, Vec<Node>, usize),
    Square(usize, Vec<Node>, usize),
    Braces(usize, usize),
}

impl Part {
    pub fn first(self) -> usize {
        match self {
            Self::Token(index) | Self::Braces(index, _) => index,
        }
    }

    pub fn last(self) -> usize {
        match self {
            Self::Token(index) | Self::Braces(_, index) => index,
        }
    }
}

impl Node {
    pub fn is_round(&self) -> bool {
        matches!(self, Self::Round(..))
    }

    pub fn is_word(&self) -> bool {
        matches!(self, Self::Word(_))
    }
}

/// `None` when the parentheses don't match.
pub(super) fn group(code: Code, parts: &[Part]) -> Option<Vec<Node>> {
    let mut open: Vec<(usize, Vec<Node>)> = Vec::new();
    let mut nodes = Vec::with_capacity(parts.len());
    for &part in parts {
        let index = match part {
            Part::Braces(open, close) => {
                nodes.push(Node::Braces(open, close));
                continue;
            }
            Part::Token(index) => index,
        };
        match code.bracket(index) {
            Some(Bracket::Open(_)) if open.len() == MAX_DEPTH => return None,
            Some(Bracket::Open(_)) => open.push((index, std::mem::take(&mut nodes))),
            Some(Bracket::Close(shape)) => {
                let (start, around) = open.pop()?;
                if code.bracket(start) != Some(Bracket::Open(shape)) {
                    return None;
                }
                let inside = std::mem::replace(&mut nodes, around);
                nodes.push(if shape == Shape::Round {
                    Node::Round(start, inside, index)
                } else {
                    Node::Square(start, inside, index)
                });
            }
            None if code.is_word(index) => nodes.push(Node::Word(index)),
            None => nodes.push(Node::Other(index)),
        }
    }
    open.is_empty().then_some(nodes)
}

/// All the words, those between parentheses included.
pub(super) fn collect_words(nodes: &[Node], words: &mut Vec<usize>) {
    for node in nodes {
        match node {
            Node::Word(index) => words.push(*index),
            Node::Round(_, inside, _) | Node::Square(_, inside, _) => collect_words(inside, words),
            _ => {}
        }
    }
}

/// The tokens of the nodes, without what is inside the braces.
pub(super) fn flatten(nodes: &[Node], text: &mut Vec<usize>) {
    for node in nodes {
        match node {
            Node::Word(index) | Node::Other(index) => text.push(*index),
            Node::Braces(open, close) => text.extend([*open, *close]),
            Node::Round(open, inside, close) | Node::Square(open, inside, close) => {
                text.push(*open);
                flatten(inside, text);
                text.push(*close);
            }
        }
    }
}

/// Short questions about nodes.
impl Code<'_, '_> {
    pub(super) fn node_is(&self, node: &Node, symbol: &str) -> bool {
        matches!(node, Node::Other(index) if self.is(*index, symbol))
    }

    pub(super) fn node_mark(&self, node: &Node) -> Mark {
        match node {
            Node::Word(index) => self.mark(*index),
            _ => Mark::None,
        }
    }

    /// `*`, or `^` for the blocks of Apple.
    pub(super) fn node_is_star(&self, node: &Node) -> bool {
        matches!(node, Node::Other(index) if self.mark(*index) == Mark::Star)
    }
}
