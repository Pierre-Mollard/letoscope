//! What is shown above the functions: how many times each one is used.

use gen_lsp_types::{CodeLens, CodeLensOptions, Command, Position, Range};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// What an editor can do with it: show the uses. The server doesn't know it, as only the editor has a list to show.
const USES: &str = "letoscope.uses";

/// What the editor gives back to know the number.
#[derive(Debug, Deserialize, Serialize)]
pub struct Data {
    pub path: String,
    pub name: String,
    /// Where it was: a function can be there several times, on several `#if` sides.
    pub start: usize,
    /// The same place, for the editor.
    pub place: Position,
}

pub fn options() -> CodeLensOptions {
    CodeLensOptions {
        resolve_provider: Some(true),
        ..CodeLensOptions::default()
    }
}

/// The editor asks the number when it shows the line. Neovim writes it above the start of the range.
pub fn unknown(range: Range, data: &Data) -> CodeLens {
    CodeLens {
        range,
        command: None,
        data: Some(json!(data)),
    }
}

/// How much a function is used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Used {
    Times(usize),
    /// Counting would take too long.
    InFiles(usize),
}

pub fn known(lens: CodeLens, used: Used) -> CodeLens {
    let title = match used {
        Used::Times(1) => "1 use".into(),
        Used::Times(count) => format!("{count} uses"),
        Used::InFiles(count) => format!("used in about {count} files"),
    };
    let place = lens.data.as_ref().map(|data| data["place"].clone());
    CodeLens {
        command: Some(Command {
            title,
            tooltip: None,
            command: USES.into(),
            arguments: place.map(|place| vec![place]),
        }),
        ..lens
    }
}
