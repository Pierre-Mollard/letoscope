//! The parameters of the function that is being called, as the editor wants them.

use c_queries::{Doc, Signature};
use gen_lsp_types::{
    Documentation, MarkupContent, MarkupKind, ParameterInformation, SignatureHelp,
    SignatureHelpOptions, SignatureInformation,
};

use crate::hover::{MOST_SHOWN, block, quoted, shortened};

/// The window is over the code that the user is writing.
const MOST_LINES: usize = 5;

pub fn options() -> SignatureHelpOptions {
    let characters = |all: &[&str]| Some(all.iter().map(ToString::to_string).collect());
    SignatureHelpOptions {
        trigger_characters: characters(&["(", ","]),
        // The call is closed: the one around it comes back, or the window closes.
        retrigger_characters: characters(&[")"]),
        ..SignatureHelpOptions::default()
    }
}

/// `has_offsets` is whether the editor takes the places of the parameters, and not only their text.
pub fn to_help(found: Vec<Signature>, has_offsets: bool) -> SignatureHelp {
    // The first one that can have as many arguments.
    let active = found.iter().position(|one| one.active.is_some());
    let active = active.unwrap_or_default();
    let parameter = found.get(active).and_then(|one| one.active);
    let signatures = found
        .into_iter()
        .map(|one| to_information(one, has_offsets));
    SignatureHelp {
        signatures: signatures.collect(),
        active_signature: Some(active as u32),
        active_parameter: parameter.map(|number| (number as u32).into()),
    }
}

fn markdown(value: String) -> Documentation {
    Documentation::MarkupContent(MarkupContent {
        kind: MarkupKind::Markdown,
        value,
    })
}

fn to_information(one: Signature, has_offsets: bool) -> SignatureInformation {
    // The offsets are the ones of UTF-16, whatever the editor uses for the text of the files.
    let units = |end: usize| one.label[..end].encode_utf16().count() as u32;
    let doc = one.comment.as_deref().and_then(Doc::read);
    let parameters = one.parameters.iter().map(|range| {
        // `const char *name`, or `int sizes[4]`
        let parameter = &one.label[range.clone()];
        let mut words = parameter.split(|one: char| !one.is_alphanumeric() && one != '_');
        let text = doc
            .as_ref()
            .and_then(|doc| words.by_ref().rev().find_map(|word| doc.parameter(word)));
        let documentation = text.map(|text| markdown(text.to_owned()));
        let label = if has_offsets {
            (units(range.start), units(range.end)).into()
        } else {
            one.label[range.clone()].to_owned().into()
        };
        ParameterInformation {
            label,
            documentation,
        }
    });
    let mut about = String::new();
    if let Some(when) = &one.when {
        about = format!("when {}\n\n", quoted(&shortened(when, MOST_SHOWN)));
    }
    if let Some(doc) = &doc {
        let lines: Vec<&str> = doc.text.lines().take(MOST_LINES).collect();
        // Not a part of some code.
        let lines = lines.split(|line| line.starts_with("```")).next();
        about += &lines.unwrap_or_default().join("\n");
    } else if let Some(comment) = &one.comment {
        let lines: Vec<&str> = comment.lines().take(MOST_LINES).collect();
        block(&mut about, "text", &lines.join("\n"));
    }
    // With too many arguments, no parameter is the right one, but some editors would then show the first one.
    let parameters = one.active.map(|_| parameters.collect());
    SignatureInformation {
        parameters,
        documentation: (!about.is_empty()).then(|| markdown(about.trim_end().to_owned())),
        active_parameter: one.active.map(|number| (number as u32).into()),
        label: one.label,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_of_the_parameters() {
        let one = |active| Signature {
            label: "void é😀(int a, int b)".into(),
            parameters: vec![12..17, 19..24],
            active,
            comment: Some("1\n2\n3\n4\n5\n6".into()),
            when: Some("defined(A)".into()),
        };
        let help = to_help(vec![one(None), one(Some(1))], true);
        assert_eq!(help.active_signature, Some(1));
        let shown = serde_json::to_value(&help).unwrap();
        assert_eq!(shown["activeParameter"], 1);
        assert!(shown["signatures"][0]["parameters"].is_null());
        let parameters = &shown["signatures"][1]["parameters"];
        assert_eq!(parameters[0]["label"], serde_json::json!([9, 14]));
        let about = shown["signatures"][1]["documentation"]["value"].as_str();
        assert_eq!(
            about,
            Some("when `defined(A)`\n\n```text\n1\n2\n3\n4\n5\n```")
        );
        let help = serde_json::to_value(to_help(vec![one(Some(0))], false)).unwrap();
        assert_eq!(help["signatures"][0]["parameters"][1]["label"], "int b");
    }
}
