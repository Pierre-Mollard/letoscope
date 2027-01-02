//! What is wrong in a file, and how to repair it, as LSP wants it.

use std::collections::HashMap;
use std::ops::Range;

use c_queries::DiagnosticKind;
use gen_lsp_types::{
    CodeAction, CodeActionKind, Diagnostic, DiagnosticRelatedInformation, DiagnosticSeverity,
    DiagnosticTag, Location, TextEdit, Uri, WorkspaceEdit,
};

use crate::text::{Encoding, Text};

/// A file that is open, to talk about its places.
pub struct Place<'t> {
    pub uri: &'t Uri,
    pub text: &'t Text,
    pub encoding: Encoding,
}

impl Place<'_> {
    fn range(&self, range: &Range<usize>) -> gen_lsp_types::Range {
        self.text.range(range, self.encoding)
    }

    /// `has_others`: the editor can show another place.
    pub fn diagnostic(&self, found: &c_queries::Diagnostic, has_others: bool) -> Diagnostic {
        let other = found.other.as_ref().filter(|_| has_others);
        let other = other.map(|(range, message)| {
            let location = Location {
                uri: self.uri.clone(),
                range: self.range(range),
            };
            vec![DiagnosticRelatedInformation::new(location, message.clone())]
        });
        Diagnostic {
            range: self.range(&found.range),
            severity: Some(severity_of(found)),
            code: Some(name_of(found.kind).to_owned().into()),
            code_description: None,
            source: Some("letoscope".into()),
            message: found.message.clone().into(),
            tags: match found.kind {
                DiagnosticKind::Old => Some(vec![DiagnosticTag::Deprecated]),
                kind => is_useless(kind).then(|| vec![DiagnosticTag::Unnecessary]),
            },
            related_information: other,
            data: None,
        }
    }

    /// What repairs it.
    pub fn action(&self, found: &c_queries::Diagnostic) -> Option<CodeAction> {
        let fix = found.fix.as_ref()?;
        let edits = fix.edits.iter().map(|(range, text)| TextEdit {
            range: self.range(range),
            new_text: text.clone(),
        });
        let changes = HashMap::from([(self.uri.clone(), edits.collect())]);
        Some(CodeAction {
            title: fix.title.clone(),
            kind: Some(CodeActionKind::QuickFix),
            diagnostics: Some(vec![self.diagnostic(found, false)]),
            is_preferred: Some(true),
            edit: Some(WorkspaceEdit {
                changes: Some(changes),
                ..WorkspaceEdit::default()
            }),
            ..CodeAction::default()
        })
    }
}

fn is_useless(kind: DiagnosticKind) -> bool {
    use DiagnosticKind::*;
    matches!(kind, UselessInclude | NeverTrue | Unused | UnusedParameter)
}

fn severity_of(found: &c_queries::Diagnostic) -> DiagnosticSeverity {
    match found.kind {
        kind if is_useless(kind) => DiagnosticSeverity::Hint,
        DiagnosticKind::Old => DiagnosticSeverity::Hint,
        DiagnosticKind::NotChecked => DiagnosticSeverity::Information,
        kind if !kind.is_error() => DiagnosticSeverity::Warning,
        _ if found.is_always => DiagnosticSeverity::Error,
        _ => DiagnosticSeverity::Warning,
    }
}

/// The code of each kind: to choose what to show, in the editor or in `letoscope.toml`.
pub const KINDS: [(DiagnosticKind, &str); 64] = [
    (DiagnosticKind::Syntax, "syntax"),
    (DiagnosticKind::MissingFile, "missing-file"),
    (DiagnosticKind::UnknownName, "unknown-name"),
    (DiagnosticKind::UnknownField, "unknown-field"),
    (DiagnosticKind::Arguments, "arguments"),
    (DiagnosticKind::BrokenGuard, "broken-guard"),
    (DiagnosticKind::UselessInclude, "useless-include"),
    (DiagnosticKind::NeverTrue, "never-true"),
    (DiagnosticKind::Unused, "unused"),
    (DiagnosticKind::UnusedParameter, "unused-parameter"),
    (DiagnosticKind::Old, "old"),
    (DiagnosticKind::IgnoredResult, "ignored-result"),
    (DiagnosticKind::Repeated, "repeated"),
    (DiagnosticKind::UnknownLabel, "unknown-label"),
    (DiagnosticKind::Misplaced, "misplaced"),
    (DiagnosticKind::MissingReturn, "missing-return"),
    (DiagnosticKind::ReturnValue, "return-value"),
    (DiagnosticKind::NoValue, "no-value"),
    (DiagnosticKind::AssignedTest, "assigned-test"),
    (DiagnosticKind::EmptyBody, "empty-body"),
    (DiagnosticKind::Indentation, "indentation"),
    (DiagnosticKind::DoesNothing, "does-nothing"),
    (DiagnosticKind::Different, "different-declaration"),
    (DiagnosticKind::MissingCase, "missing-case"),
    (DiagnosticKind::Format, "format"),
    (DiagnosticKind::WrongType, "wrong-type"),
    (DiagnosticKind::WrongPointer, "wrong-pointer"),
    (DiagnosticKind::NotAPointer, "not-a-pointer"),
    (DiagnosticKind::NotAPlace, "not-a-place"),
    (DiagnosticKind::NotANumber, "not-a-number"),
    (DiagnosticKind::NotAFunction, "not-a-function"),
    (DiagnosticKind::ConstRemoved, "const-removed"),
    (DiagnosticKind::ConstWritten, "const-written"),
    (DiagnosticKind::SignCompared, "sign-compared"),
    (DiagnosticKind::TooBig, "too-big"),
    (DiagnosticKind::OutOfArray, "out-of-array"),
    (DiagnosticKind::DividedByZero, "divided-by-zero"),
    (DiagnosticKind::LongShift, "long-shift"),
    (DiagnosticKind::PointerSize, "pointer-size"),
    (DiagnosticKind::ReturnedLocal, "returned-local"),
    (DiagnosticKind::UnknownEscape, "unknown-escape"),
    (DiagnosticKind::VoidValue, "void-value"),
    (DiagnosticKind::NotAConstant, "not-a-constant"),
    (DiagnosticKind::WrongDeclaration, "wrong-declaration"),
    (DiagnosticKind::Order, "order"),
    (DiagnosticKind::AlwaysSame, "always-same"),
    (DiagnosticKind::TextCompared, "text-compared"),
    (DiagnosticKind::NoOrder, "no-order"),
    (DiagnosticKind::GivenTwice, "given-twice"),
    (DiagnosticKind::MacroRedefined, "macro-redefined"),
    (DiagnosticKind::NotChecked, "not-checked"),
    (DiagnosticKind::Overflow, "overflow"),
    (DiagnosticKind::EarlyOverflow, "early-overflow"),
    (DiagnosticKind::LostValue, "lost-value"),
    (DiagnosticKind::MixedEnums, "mixed-enums"),
    (DiagnosticKind::PointerCompared, "pointer-compared"),
    (DiagnosticKind::CutPointer, "cut-pointer"),
    (DiagnosticKind::UselessAbs, "useless-abs"),
    (DiagnosticKind::SizeLost, "size-lost"),
    (DiagnosticKind::LossyConversion, "lossy-conversion"),
    (DiagnosticKind::SignConversion, "sign-conversion"),
    (DiagnosticKind::PointerSign, "pointer-sign"),
    (DiagnosticKind::ConstCast, "const-cast"),
    (DiagnosticKind::CastAlign, "cast-align"),
];

pub fn name_of(kind: DiagnosticKind) -> &'static str {
    let found = KINDS.iter().find(|(one, _)| *one == kind);
    found.expect("each kind is there").1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_has_a_name() {
        let names: std::collections::HashSet<&str> = KINDS.iter().map(|(_, name)| *name).collect();
        assert_eq!(names.len(), KINDS.len());
    }
}
