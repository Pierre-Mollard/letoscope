//! What is proposed while the user types, as the editor wants it.

use std::path::Path;

use c_queries::{Proposal, ProposalKind, Proposals};
use gen_lsp_types::{
    CompletionItem, CompletionItemKind, CompletionItemLabelDetails, CompletionItemTextEdit,
    CompletionList, CompletionOptions, Position, Range, TextEdit,
};
use serde::{Deserialize, Serialize};

use crate::hover::{MOST_SHOWN, shortened};

/// After each of them, the editor asks without any letter: `a->`, `#include <sys/`.
const TRIGGERS: [&str; 5] = [".", ">", "<", "\"", "/"];

pub fn options() -> CompletionOptions {
    CompletionOptions {
        trigger_characters: Some(TRIGGERS.map(str::to_owned).to_vec()),
        resolve_provider: Some(true),
        ..CompletionOptions::default()
    }
}

/// Where a name is declared. The editor gives it back to ask for its details, when the name is selected.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Data {
    pub path: String,
    pub start: usize,
    /// The offset is in the text of the editor, and not in the one that the project has.
    pub is_typed: bool,
}

/// Whether a list is worth being shown. `a > ` also ends with one of the characters that ask for it.
pub fn is_useful(found: &Proposals, is_after_character: bool) -> bool {
    let mut list = found.list.iter();
    let is_expected = |one: &Proposal| matches!(one.kind, ProposalKind::Field | ProposalKind::File);
    !is_after_character || !found.word.is_empty() || list.next().is_some_and(is_expected)
}

/// `range` is the one of the word that is being typed, and `position` gives the one of an offset.
pub fn to_list(
    found: Proposals,
    range: Range,
    position: &dyn Fn(usize) -> Position,
) -> CompletionList {
    let items = found.list.into_iter().enumerate();
    CompletionList {
        is_incomplete: !found.is_complete,
        items: items
            .map(|(number, one)| to_item(number, one, range, position))
            .collect(),
        ..CompletionList::default()
    }
}

fn to_item(
    number: usize,
    one: Proposal,
    range: Range,
    position: &dyn Fn(usize) -> Position,
) -> CompletionItem {
    let missing = || {
        let path = &one.place.as_ref().filter(|_| one.is_missing)?.path;
        if let Some(added) = &one.include {
            let doubt = if added.is_out_of_reach {
                ", not in the include folders"
            } else {
                ""
            };
            return Some(format!("adds {}{doubt}", added.path));
        }
        let name = Path::new(path).file_name()?.to_string_lossy();
        Some(format!("{name} is not included"))
    };
    let when = one
        .when
        .as_ref()
        .map(|when| format!("when {}", shortened(when, MOST_SHOWN)));
    let description = missing().or(when);
    CompletionItem {
        kind: Some(kind_of(one.kind)),
        // An editor that sorts the names in its own way starts from this order.
        sort_text: Some(format!("{number:04}")),
        filter_text: Some(one.name.clone()),
        text_edit: Some(CompletionItemTextEdit::TextEdit(TextEdit {
            range,
            new_text: one.name.clone(),
        })),
        // The editor does it with the name, when this one is accepted.
        additional_text_edits: one.include.map(|added| {
            let at = position(added.at);
            let range = Range { start: at, end: at };
            vec![TextEdit {
                range,
                new_text: added.text,
            }]
        }),
        detail: one.code.as_deref().map(on_one_line),
        label_details: description.map(|description| CompletionItemLabelDetails {
            description: Some(description),
            detail: None,
        }),
        data: one.place.map(|place| {
            let data = Data {
                path: place.path,
                start: place.start,
                is_typed: place.is_typed,
            };
            serde_json::to_value(data).expect("it is plain data")
        }),
        label: one.name,
        ..CompletionItem::default()
    }
}

/// `struct { int a; } *b` is often written on several lines.
fn on_one_line(code: &str) -> String {
    const MOST: usize = 80;
    let words: Vec<&str> = code.split_whitespace().collect();
    let line = words.join(" ");
    if line.chars().count() <= MOST {
        return line;
    }
    line.chars().take(MOST).chain("...".chars()).collect()
}

fn kind_of(kind: ProposalKind) -> CompletionItemKind {
    match kind {
        ProposalKind::Local | ProposalKind::Variable => CompletionItemKind::Variable,
        ProposalKind::Field => CompletionItemKind::Field,
        ProposalKind::Label => CompletionItemKind::Reference,
        ProposalKind::Function => CompletionItemKind::Function,
        ProposalKind::Macro => CompletionItemKind::Constant,
        ProposalKind::Type => CompletionItemKind::Class,
        ProposalKind::Struct => CompletionItemKind::Struct,
        ProposalKind::Enum => CompletionItemKind::Enum,
        ProposalKind::EnumValue => CompletionItemKind::EnumMember,
        ProposalKind::Keyword => CompletionItemKind::Keyword,
        ProposalKind::File => CompletionItemKind::File,
    }
}
