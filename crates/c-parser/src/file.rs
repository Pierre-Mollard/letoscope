use crate::code::Code;
use crate::declaration::Declarations;
use crate::declaration::flow::Flow;
use crate::directive::Directives;
use crate::file_info::FileInfo;
use crate::headers::Includes;
use crate::macros::{self, Macros};
use crate::source::Source;
use crate::token::Token;
use crate::types::Definitions;
use crate::uses::Uses;

/// The declarations and the uses together: both follow the same paths.
pub(crate) fn read_code(
    source: &Source,
    tokens: &[Token],
    directives: &Directives,
    asked: Asked,
) -> (Declarations, Uses) {
    let code = Code { source, tokens };
    let flow = Flow::new(code, directives);
    let declarations = Declarations::read_flow(code, directives, &flow);
    let uses = Uses::read_flow(code, &flow, &declarations, asked);
    (declarations, uses)
}

/// What is asked about a file, besides what `CFile` gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Asked {
    Nothing,
    /// The local names.
    Locals,
    /// The local names and the types.
    Types,
    /// The local names and what is wrong.
    Mistakes,
}

/// What is read in a file.
pub(crate) struct Found {
    pub declarations: Declarations,
    pub uses: Uses,
    pub includes: Includes,
    /// The types, when they are asked and a macro was replaced. Otherwise, they are the ones of the file as it is written.
    pub definitions: Option<Definitions>,
}

/// The same with the macros of the project, and what the file includes.
pub(crate) fn read_file(
    source: &Source,
    tokens: &[Token],
    directives: &Directives,
    path: &str,
    macros: &Macros,
    asked: Asked,
) -> Found {
    let (declarations, uses) = read_code(source, tokens, directives, asked);
    let first = macros::Read {
        source,
        tokens,
        directives,
        declarations,
        uses,
        definitions: None,
        asked,
    };
    let mut includes = Includes::read(path, source, directives);
    includes.complete(macros.headers().given());
    let (declarations, uses, definitions) = macros::read(first, &includes, macros);
    Found {
        declarations,
        uses,
        includes,
        definitions,
    }
}

/// Everything the parser knows about one file.
#[derive(Debug)]
pub struct CFile {
    pub tokens: Vec<Token>,
    pub directives: Directives,
    pub includes: Includes,
    pub declarations: Declarations,
    pub uses: Uses,
    pub info: FileInfo,
}

impl CFile {
    /// Reads a file alone: only the macros that it defines are known.
    pub fn read(source: &Source) -> Self {
        Self::read_with(source, "", &Macros::default())
    }

    /// Reads a file with the macros of its project. The path starts from the same folder as those
    /// given to [`Macros::add`].
    pub fn read_with(source: &Source, path: &str, macros: &Macros) -> Self {
        let tokens = source.tokens();
        let directives = Directives::read(source, &tokens);
        let found = read_file(source, &tokens, &directives, path, macros, Asked::Nothing);
        let Found {
            declarations,
            mut uses,
            includes,
            ..
        } = found;
        uses.in_macros = macros::definition_uses(source, &tokens, &directives);
        let info = FileInfo::read(source, &tokens, &directives, &declarations);
        Self {
            tokens,
            directives,
            includes,
            declarations,
            uses,
            info,
        }
    }
}
