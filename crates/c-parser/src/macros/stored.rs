//! Whether a macro puts one of its arguments in a structure: `{ .show = _show }`, `name, function, 2` or `(a)->run = (f)`. The
//! structure is only known where the macro is used.

use super::text::{Item, Piece};
use crate::code::Shape;
use crate::mark::Mark;

/// A bracket that is open, or the whole macro.
struct Around {
    /// `None` for the macro itself.
    shape: Option<Shape>,
    /// Where the current value starts.
    start: usize,
    has_comma: bool,
}

pub(super) fn stores_argument(items: &[Item]) -> bool {
    let is_whole = |shape| Around {
        shape,
        start: 0,
        has_comma: false,
    };
    let mut open = vec![is_whole(None)];
    let mut pieces: Vec<&Piece> = Vec::new();
    for item in items {
        let piece = match item {
            Item::Piece(piece) => piece,
            Item::Choice(_, sides) => {
                if sides.iter().any(|side| stores_argument(side)) {
                    return true;
                }
                continue;
            }
        };
        let is_end = matches!(piece.mark, Mark::Comma | Mark::Close(_)) || piece.is_symbol(";");
        if is_end && let Some(around) = open.last_mut() {
            around.has_comma |= piece.mark == Mark::Comma;
            if is_stored(&pieces[around.start..], around) {
                return true;
            }
            around.start = pieces.len() + 1;
        }
        match piece.mark {
            Mark::Open(shape) => {
                pieces.push(piece);
                open.push(Around {
                    start: pieces.len(),
                    ..is_whole(Some(shape))
                });
                continue;
            }
            Mark::Close(_) if open.len() > 1 => _ = open.pop(),
            _ => {}
        }
        pieces.push(piece);
    }
    let around = &open[0];
    open.len() == 1 && is_stored(pieces.get(around.start..).unwrap_or_default(), around)
}

/// Whether a value, between two commas or semicolons, is only an argument that goes in a structure.
fn is_stored(value: &[&Piece], around: &Around) -> bool {
    let is_assigned = value.iter().position(|piece| piece.is_symbol("="));
    let is_list = around.shape == Some(Shape::Curly) || around.shape.is_none() && around.has_comma;
    let (is_there, value) = match is_assigned {
        // `.a = b`, `a->b = c`, `[A] = b`
        Some(at) => {
            let is_field = at >= 2 && value[at - 2].mark == Mark::Access;
            let is_index = at >= 1 && value[at - 1].mark == Mark::Close(Shape::Square);
            (is_field || is_index && is_list, &value[at + 1..])
        }
        None => (is_list, value),
    };
    is_there && is_argument(value)
}

/// `a`, `(a)`, `&a` or `(foo_t)(a)`
fn is_argument(value: &[&Piece]) -> bool {
    let is_close = |piece: &&&Piece| piece.is_close();
    let count = value.iter().rev().take_while(is_close).count();
    let Some((last, before)) = value[..value.len() - count].split_last() else {
        return false;
    };
    let is_part = |piece: &&Piece| {
        piece.is_word()
            || piece.is_open()
            || piece.is_close()
            || piece.is_symbol("&")
            || piece.is_symbol("*")
    };
    let mut pairs = value.windows(2);
    last.is_word()
        && last.is_original()
        && before.iter().all(is_part)
        // `f(a)`
        && !pairs.any(|pair| pair[0].is_word() && pair[1].is_open())
}
