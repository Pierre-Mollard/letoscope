//! The messages that are not in LSP, for the plugin of an editor: `editors/nvim`. The others don't need them.

use c_queries::{AboutPlace, AddedParameter, MacroSteps, PlaceKind};
use gen_lsp_types::{
    Location, Position, Range, TextDocumentIdentifier, TextDocumentPositionParams, WorkspaceEdit,
};
use serde::{Deserialize, Serialize};

/// Some places, with what LSP can't say of each one.
pub const PLACES: &str = "letoscope/places";

/// What a macro becomes, step by step.
pub const MACRO: &str = "letoscope/macro";

/// All the versions of a function, a macro or a type, to put them side by side.
pub const VERSIONS: &str = "letoscope/versions";

/// A change of the code that the user looks at before it is made. It is the answer of a command.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub title: String,
    /// The lines before and after, as a `diff`.
    pub text: String,
    /// Whether there is something in `edit`.
    pub has_sure: bool,
    pub edit: WorkspaceEdit,
    /// The same, with the places that are not sure.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub all: Option<WorkspaceEdit>,
    /// What nothing uses any more once it is done: the user can delete it too.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unused: Vec<UnusedThing>,
}

/// A function, a variable or a macro that nothing uses any more.
#[derive(Clone, Debug, Serialize)]
pub struct UnusedThing {
    pub name: String,
    pub what: &'static str,
    pub path: String,
    /// `src/a.c:12: static int size(void)`
    pub line: String,
}

/// A change that is asked without any place.
#[derive(Clone, Debug)]
pub enum WholeChange {
    Settle(SettleParams),
    Delete(DeleteParams),
    Move(MoveParams),
}

/// A function goes to another file.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MoveParams {
    #[serde(flatten)]
    pub place: TextDocumentPositionParams,
    pub name: Option<String>,
    /// The path, from the folder of the project. Without it, the user picks one of `files`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
}

/// An option that is always on, or always off.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettleParams {
    /// `CONFIG_SMP`, or `USE_JEMALLOC`.
    pub name: String,
    pub is_on: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct DeleteParams {
    pub things: Vec<Thing>,
}

/// The name of something, and the file of its definition.
#[derive(Clone, Debug, Deserialize)]
pub struct Thing {
    pub name: String,
    pub path: String,
}

/// The parameters of a function changed. The editor asks the values of the new ones before it gives this back.
#[derive(Debug, Serialize, Deserialize)]
pub struct ParametersParams {
    #[serde(flatten)]
    pub place: TextDocumentPositionParams,
    #[serde(default)]
    pub added: Vec<Added>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub values: Option<Vec<String>>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Added {
    pub name: String,
    /// `bool wait`
    pub text: String,
    pub default: String,
}

impl From<AddedParameter> for Added {
    fn from(one: AddedParameter) -> Self {
        Self {
            name: one.name,
            text: one.text,
            default: one.default,
        }
    }
}

/// The server says which build is selected.
pub const BUILD: &str = "letoscope/build";

/// The user asked to format, or saves a file. LSP has the same question for both.
pub const FORMAT: &str = "letoscope/format";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormatParams {
    pub text_document: TextDocumentIdentifier,
    /// The selected lines. Without it, all of them.
    pub range: Option<Range>,
    #[serde(default)]
    pub is_save: bool,
}

/// The server says whether the files are formatted when they are saved.
pub const FORMAT_ON_SAVE: &str = "letoscope/formatOnSave";

/// The files of the project and the links between them, for the map. The answer is the path of a file with them: there can be millions.
pub const OUTLINE: &str = "letoscope/outline";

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
    /// Where the type of the variable is defined.
    Type,
    Implementation,
    References,
    /// The calls of the function, also through the pointers.
    Callers,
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
    /// What is defined or declared there. Nothing for a use.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// For a call: `possible, through ops.run`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doubt: Option<String>,
}

impl Place {
    pub fn is_use(&self) -> bool {
        self.kind == Some("use")
    }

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
            name: None,
            doubt: None,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Versions {
    pub name: String,
    pub versions: Vec<Version>,
    /// The number of the one under the cursor.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct Version {
    /// `src/a.c:12`
    pub place: String,
    /// Where its name is.
    pub location: Location,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    /// All its lines, with its comment.
    pub text: String,
    /// The line of the file where this text starts, from 0.
    pub first_line: u32,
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
