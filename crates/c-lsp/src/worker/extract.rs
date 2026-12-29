//! Puts the selected code in a variable, or in a function of its own.

use c_queries::{Code, Extracted};
use gen_lsp_types::{
    CodeAction, CodeActionKind, Command, Position, TextDocumentIdentifier,
    TextDocumentPositionParams,
};

use super::{Owner, Question, to_value};
use crate::selected::NAME;
use crate::text::Text;

impl Owner {
    /// Only what gives the same program is offered.
    pub(super) fn offer_extractions(
        &self,
        code: &Code,
        question: &Question,
        end: Position,
    ) -> Vec<CodeAction> {
        let text = question.text.bytes();
        let end = question.text.offset(end, self.editor.encoding);
        if end <= question.offset {
            return Vec::new();
        }
        let selected = question.offset..end;
        let variable = c_queries::extract_variable(code, &question.path, text, selected.clone());
        let function = c_queries::extract_function(code, &question.path, text, selected);
        let found = [("variable", variable), ("function", function)].into_iter();
        let found = found.filter_map(|(what, change)| {
            self.extraction(question, format!("extract a {what}"), change?)
        });
        found.collect()
    }

    fn extraction(
        &self,
        question: &Question,
        title: String,
        change: Extracted,
    ) -> Option<CodeAction> {
        let mut new = question.text.bytes().to_vec();
        for (range, text) in change.edits.iter().rev() {
            new.splice(range.clone(), text.bytes());
        }
        let new = Text::new(new);
        let opened = self.editor.open.get(&question.path)?;
        let place = TextDocumentPositionParams {
            text_document: TextDocumentIdentifier {
                uri: opened.uri.clone(),
            },
            position: new.position(change.at, self.editor.encoding),
        };
        let (edit, _) = self
            .edit(vec![(question.path.clone(), change.edits)])
            .ok()?;
        Some(CodeAction {
            title: title.clone(),
            kind: Some(CodeActionKind::RefactorExtract),
            edit: Some(edit),
            // The plugin asks for a better name. For the other editors, it does nothing.
            command: Some(Command {
                title,
                command: NAME.to_owned(),
                arguments: Some(vec![to_value(place)]),
                ..Command::default()
            }),
            ..CodeAction::default()
        })
    }
}
