use crate::code::Code;
use crate::declaration::Declarations;
use crate::declaration::flow::Flow;
use crate::directive::Directives;
use crate::file_info::FileInfo;
use crate::headers::Includes;
use crate::macros::{self, Macros};
use crate::source::Source;
use crate::token::Token;
use crate::uses::Uses;

/// The declarations and the uses together: both follow the same paths.
pub(crate) fn read_code(
    source: &Source,
    tokens: &[Token],
    directives: &Directives,
) -> (Declarations, Uses) {
    let code = Code { source, tokens };
    let flow = Flow::new(code, directives);
    let declarations = Declarations::read_flow(code, directives, &flow);
    let uses = Uses::read_flow(code, &flow, &declarations);
    (declarations, uses)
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
        let (declarations, uses) = read_code(source, &tokens, &directives);
        let first = macros::Read {
            source,
            tokens: &tokens,
            directives: &directives,
            declarations,
            uses,
        };
        let includes = Includes::read(path, source, &directives);
        let (declarations, mut uses) = macros::read(first, &includes, macros);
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
