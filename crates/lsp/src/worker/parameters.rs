//! The calls and the declarations of a function whose parameters have just changed.

use std::io;

use c_queries::{Code, ParameterChange};
use gen_lsp_types::{CodeAction, CodeActionKind, Command, MessageType, TextDocumentPositionParams};

use super::preview::Preview;
use super::{Owner, Question, Reply, in_parallel, to_value};
use crate::own;
use crate::selected::PARAMETERS;

fn count(number: usize, word: &str) -> String {
    let s = if number == 1 { "" } else { "s" };
    format!("{number} {word}{s}")
}

impl Owner {
    fn parameters_of<'p>(
        &self,
        code: &Code<'p>,
        question: &Question,
    ) -> Option<ParameterChange<'p>> {
        let old = self.before(&question.path)?;
        let text = question.text.bytes();
        c_queries::changed_parameters(code, &question.path, text, question.offset, old.bytes())
    }

    /// Offers to change them, on the first lines of the function.
    pub(super) fn offer_parameters(&self, code: &Code, question: &Question) -> Option<CodeAction> {
        let change = self.parameters_of(code, question)?;
        let added = change.added();
        let values: Vec<String> = added.iter().map(|one| one.default.clone()).collect();
        let preview = self
            .change_parameters(code, &change, &values, question)
            .ok()?
            .ok()?;
        if preview.sure.is_empty() && preview.unsure_count == 0 {
            return None;
        }
        let opened = self.editor.open.get(&question.path)?;
        let place = TextDocumentPositionParams {
            text_document: gen_lsp_types::TextDocumentIdentifier {
                uri: opened.uri.clone(),
            },
            position: question
                .text
                .position(question.offset, self.editor.encoding),
        };
        let added = added.into_iter().map(own::Added::from).collect();
        let argument = own::ParametersParams {
            place,
            added,
            values: None,
        };
        Some(CodeAction {
            title: preview.title.clone(),
            kind: Some(CodeActionKind::RefactorRewrite),
            command: Some(Command {
                title: preview.title,
                command: PARAMETERS.to_owned(),
                arguments: Some(vec![to_value(argument)]),
                ..Command::default()
            }),
            ..CodeAction::default()
        })
    }

    /// Shows what changes, with these values for the parameters that are new.
    pub(super) fn follow_parameters(
        &self,
        code: &Code,
        question: &Question,
        values: &[String],
    ) -> io::Result<Reply> {
        let Some(change) = self.parameters_of(code, question) else {
            let message =
                "the parameters of this function are the ones that it had when its file was opened";
            return Ok(Reply::nothing(MessageType::Info, message));
        };
        let mut values = values.to_vec();
        let defaults = change.added().into_iter().map(|one| one.default);
        values.extend(defaults.skip(values.len()));
        Ok(
            match self.change_parameters(code, &change, &values, question)? {
                Ok(preview) => self.show_change(preview),
                Err(reason) => Reply::refused(reason),
            },
        )
    }

    fn change_parameters(
        &self,
        _code: &Code,
        change: &ParameterChange,
        values: &[String],
        question: &Question,
    ) -> io::Result<Result<Preview, String>> {
        // Nobody has changed the files that were never opened.
        let before = |path: &str| {
            let text = self.before(path).cloned().or_else(|| self.text(path))?;
            Some(text.shared())
        };
        let files: Vec<usize> = (0..change.count()).collect();
        let found = in_parallel(&files, |&number| {
            if !self.editor.client.is_waiting(&question.id) {
                return Err(io::Error::other("cancelled by the editor"));
            }
            Ok(change.in_file(number, values, &before))
        })?;
        let mut preview = Preview {
            from: question.path.clone(),
            ..Preview::default()
        };
        let (mut calls, mut declarations) = (0, 0);
        for one in found {
            let one = match one {
                Ok(one) => one,
                Err(reason) => return Ok(Err(reason)),
            };
            calls += one.calls;
            declarations += one.declarations;
            preview.unsure_count += one.unsure_calls;
            let left = one.left.iter();
            preview.left.extend(
                left.map(|(at, why)| format!("{} ({why})", self.line_of_code(&one.path, *at))),
            );
            preview.sure.push((one.path.clone(), one.sure));
            preview.unsure.push((one.path.clone(), one.unsure));
            preview.all.push((one.path, one.all));
        }
        preview.sure.retain(|(_, places)| !places.is_empty());
        for name in change.still_used() {
            let own = self.line_of_code(&question.path, question.offset);
            preview.left.push(format!("{own} (it still uses `{name}`)"));
        }
        let mut parts = Vec::new();
        if calls > 0 {
            parts.push(count(calls, "call"));
        }
        if declarations > 0 {
            parts.push(count(declarations, "declaration"));
        }
        if parts.is_empty() {
            parts.push(format!(
                "{} that can be something else",
                count(preview.unsure_count, "place")
            ));
        }
        preview.title = format!("change {} of `{}`", parts.join(" and "), change.name());
        Ok(Ok(preview))
    }
}
