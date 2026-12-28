//! The messages that are not in LSP, for the plugin of an editor: `editors/nvim`. The others don't need them.

use c_ide::{AboutPlace, MacroSteps, PlaceKind};
use gen_lsp_types::{Location, Position, TextDocumentIdentifier};
use serde::{Deserialize, Serialize};

/// Some places, with what LSP can't say of each one.
pub const PLACES: &str = "letoscope/places";

/// What a macro becomes, step by step.
pub const MACRO: &str = "letoscope/macro";

/// The server says which build is selected.
pub const BUILD: &str = "letoscope/build";

/// A tool of a coding agent. The answer is a text.
pub const TOOL: &str = "letoscope/tool";

#[derive(Clone, Debug, Deserialize)]
pub struct ToolCall {
    pub tool: String,
    pub name: Option<String>,
    pub path: Option<String>,
    pub direction: Option<Direction>,
    pub depth: Option<usize>,
    /// Only the callers that are there.
    pub folder: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Callers,
    Callees,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlacesParams {
    pub text_document: TextDocumentIdentifier,
    pub position: Position,
    pub what: What,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum What {
    Definition,
    Declaration,
    Implementation,
    References,
}

/// A place of an answer of LSP, and what is there.
#[derive(Debug, Serialize)]
pub struct Place {
    #[serde(flatten)]
    location: Location,
    /// Its line, without the spaces around it.
    text: String,
    /// `definition`, `declaration` or `use`. Nothing for a file that isn't C.
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    when: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    inside: Option<String>,
}

impl Place {
    pub fn new(location: Location, line: &[u8], about: Option<AboutPlace>) -> Self {
        let kind = about.as_ref().map(|about| match about.kind {
            PlaceKind::Definition => "definition",
            PlaceKind::Declaration => "declaration",
            PlaceKind::Use => "use",
        });
        let (when, inside) = about.map_or((None, None), |about| (about.when, about.inside));
        Self {
            location,
            text: String::from_utf8_lossy(line).trim().to_owned(),
            kind,
            when,
            inside,
        }
    }
}

/// A macro, and what it becomes for each of its definitions.
#[derive(Debug, Serialize)]
pub struct Macro {
    pub name: String,
    pub definitions: Vec<Definition>,
}

#[derive(Debug, Serialize)]
pub struct Definition {
    /// `src/a.c:12`
    place: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    when: Option<String>,
    steps: Vec<Step>,
}

#[derive(Debug, Serialize)]
struct Step {
    /// The macros that are replaced there. None for the last one, when it is all that is left.
    replaced: Vec<String>,
    text: String,
}

impl Definition {
    pub fn new(place: String, found: MacroSteps) -> Self {
        let steps = found.steps.into_iter().map(|step| Step {
            replaced: step.replaced,
            text: step.text,
        });
        Self {
            place,
            when: found.when,
            steps: steps.collect(),
        }
    }
}
