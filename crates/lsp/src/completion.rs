//! What is proposed while the user types, as the editor wants it.

use std::path::Path;

use c_queries::{Form, Proposal, ProposalKind, Proposals};
use gen_lsp_types::{
    CompletionItem, CompletionItemKind, CompletionItemLabelDetails, CompletionItemTag,
    CompletionItemTextEdit, CompletionList, CompletionOptions, InsertTextFormat, Position, Range,
    TextEdit,
};
use serde::{Deserialize, Serialize};

use crate::hover::{MOST_SHOWN, shortened};

/// After each of them, the editor asks without any letter: `a->`, `#include <sys/`.
const TRIGGERS: [&str; 6] = [".", ">", "<", "\"", "/", "#"];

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
    let is_expected = |one: &Proposal| {
        matches!(
            one.kind,
            ProposalKind::Field | ProposalKind::File | ProposalKind::Directive
        )
    };
    !is_after_character || !found.word.is_empty() || list.next().is_some_and(is_expected)
}

/// `range` is the one of the word that is being typed, and `position` gives the one of an offset.
pub fn to_list(
    found: Proposals,
    range: Range,
    has_forms: bool,
    position: &dyn Fn(usize) -> Position,
) -> CompletionList {
    // An editor that can't fill the places of a form only gets the names.
    let is_right = |one: &Proposal| has_forms || one.kind != ProposalKind::Statement;
    let items = found.list.into_iter().filter(is_right).map(|one| Proposal {
        form: one.form.filter(|_| has_forms),
        ..one
    });
    let items = items.enumerate();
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
    let form = one.form.as_ref();
    // `while (...)` is not the word alone.
    let label = match form {
        Some(form) if one.kind == ProposalKind::Statement => form.shown(),
        _ => one.name.clone(),
    };
    CompletionItem {
        kind: Some(kind_of(one.kind)),
        // An editor that sorts the names in its own way starts from this order.
        sort_text: Some(format!("{number:04}")),
        filter_text: Some(one.name.clone()),
        text_edit: Some(CompletionItemTextEdit::TextEdit(TextEdit {
            range,
            new_text: form.map_or_else(|| one.name.clone(), snippet),
        })),
        insert_text_format: form.map(|_| InsertTextFormat::Snippet),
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
        tags: one.is_old.then(|| vec![CompletionItemTag::Deprecated]),
        label,
        ..CompletionItem::default()
    }
}

/// `push($0)`
fn snippet(form: &Form) -> String {
    let mut text = String::new();
    for (number, part) in form.0.iter().enumerate() {
        if number > 0 {
            // The last place is where the user continues.
            let number = if number + 1 == form.0.len() {
                0
            } else {
                number
            };
            text += &format!("${number}");
        }
        for letter in part.chars() {
            if matches!(letter, '$' | '}' | '\\') {
                text.push('\\');
            }
            text.push(letter);
        }
    }
    text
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
        ProposalKind::Keyword | ProposalKind::Directive | ProposalKind::Attribute => {
            CompletionItemKind::Keyword
        }
        ProposalKind::Statement => CompletionItemKind::Snippet,
        ProposalKind::File => CompletionItemKind::File,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_to_fill() {
        let form = |parts: &[&str]| Form(parts.iter().map(|part| (*part).to_owned()).collect());
        assert_eq!(snippet(&form(&["push(", ")"])), "push($0)");
        assert_eq!(
            snippet(&form(&["if (", ") {\n\t", "\n}"])),
            "if ($1) {\n\t$0\n\\}"
        );
    }

    #[test]
    fn an_editor_without_forms() {
        let found = || Proposals {
            word: 0..2,
            list: vec![
                Proposal {
                    name: "push".into(),
                    kind: ProposalKind::Function,
                    code: None,
                    when: None,
                    place: None,
                    is_missing: false,
                    is_old: false,
                    include: None,
                    form: Some(Form(vec!["push(".into(), ")".into()])),
                },
                Proposal {
                    name: "while".into(),
                    kind: ProposalKind::Statement,
                    code: None,
                    when: None,
                    place: None,
                    is_missing: false,
                    is_old: false,
                    include: None,
                    form: Some(Form(vec!["while (".into(), ") { }".into()])),
                },
            ],
            is_complete: true,
        };
        let range = Range::default();
        let shown = |has_forms: bool| {
            let list = to_list(found(), range, has_forms, &|_| Position::default());
            let items = list.items.into_iter().map(|one| {
                let Some(CompletionItemTextEdit::TextEdit(edit)) = one.text_edit else {
                    panic!("there is always one");
                };
                (one.label, edit.new_text, one.insert_text_format.is_some())
            });
            items.collect::<Vec<_>>()
        };
        assert_eq!(shown(false), [("push".into(), "push".into(), false)]);
        let expected = [
            ("push".into(), "push($0)".into(), true),
            ("while () { }".into(), "while ($0) { \\}".into(), true),
        ];
        assert_eq!(shown(true), expected);
    }
}
