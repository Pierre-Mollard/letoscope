//! What the editor shows around the code: between the words, on the side, and when something is selected step by step.

use std::ops::Range;

use c_queries::{Fold, FoldKind, ParameterName};
use gen_lsp_types::{
    FoldingRange, FoldingRangeKind, InlayHint, InlayHintKind, Position, SelectionRange,
};

use crate::hover::shortened;
use crate::text::{Encoding, Text};

fn hint(position: Position, label: String, kind: Option<InlayHintKind>) -> InlayHint {
    InlayHint {
        position,
        label: label.into(),
        kind,
        text_edits: None,
        tooltip: None,
        padding_left: Some(kind.is_none()),
        padding_right: Some(kind.is_some()),
        data: None,
    }
}

/// The conditions after an `#else` or an `#endif` that is far from its `#if`.
pub fn of_branches(
    path: &str,
    text: &Text,
    part: Range<usize>,
    encoding: Encoding,
) -> Vec<InlayHint> {
    /// The end of a line can't take more.
    const MOST: usize = 80;
    let found = c_queries::far_branches(path, text.bytes()).into_iter();
    let found = found.filter(|one| (part.start..=part.end).contains(&one.end));
    let hints = found.map(|one| {
        hint(
            text.position(one.end, encoding),
            shortened(&one.when, MOST),
            None,
        )
    });
    hints.collect()
}

/// `size:` before the argument.
pub fn of_parameters(names: &[ParameterName], text: &Text, encoding: Encoding) -> Vec<InlayHint> {
    let hints = names.iter().map(|one| {
        let position = text.position(one.start, encoding);
        hint(
            position,
            format!("{}:", one.name),
            Some(InlayHintKind::Parameter),
        )
    });
    hints.collect()
}

/// `auto a: int = 1;`
pub fn of_types(types: &[(usize, String)], text: &Text, encoding: Encoding) -> Vec<InlayHint> {
    let hints = types.iter().map(|(end, kind)| InlayHint {
        padding_right: Some(false),
        ..hint(
            text.position(*end, encoding),
            format!(": {kind}"),
            Some(InlayHintKind::Type),
        )
    });
    hints.collect()
}

pub fn folds(found: &[Fold], text: &Text, encoding: Encoding) -> Vec<FoldingRange> {
    let folds = found.iter().map(|one| {
        let range = text.range(&one.range, encoding);
        // The line of the last brace stays on the screen.
        let has_end = one.kind == FoldKind::Code && text.bytes()[..one.range.end].ends_with(b"}");
        FoldingRange {
            start_line: range.start.line,
            end_line: range.end.line - u32::from(has_end && range.end.line > range.start.line + 1),
            kind: match one.kind {
                FoldKind::Code => None,
                FoldKind::Comment => Some(FoldingRangeKind::Comment),
                FoldKind::Includes => Some(FoldingRangeKind::Imports),
            },
            ..FoldingRange::default()
        }
    });
    folds.filter(|one| one.start_line < one.end_line).collect()
}

/// From the smallest one, each one with what is around it.
pub fn steps(
    found: &[Range<usize>],
    position: Position,
    text: &Text,
    encoding: Encoding,
) -> SelectionRange {
    let mut around = None;
    for range in found.iter().rev() {
        around = Some(SelectionRange {
            range: text.range(range, encoding),
            parent: around.map(Box::new),
        });
    }
    around.unwrap_or(SelectionRange {
        range: gen_lsp_types::Range::new(position, position),
        parent: None,
    })
}
