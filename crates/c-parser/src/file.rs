use crate::declaration::Declarations;
use crate::directive::Directives;
use crate::file_info::FileInfo;
use crate::macros::{self, Macros};
use crate::source::Source;
use crate::token::Token;
use crate::uses::Uses;

/// Everything the parser knows about one file.
#[derive(Debug)]
pub struct CFile {
    pub tokens: Vec<Token>,
    pub directives: Directives,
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
        let declarations = Declarations::read(source, &tokens, &directives);
        let uses = Uses::read(source, &tokens, &directives, &declarations);
        let first = macros::Read {
            source,
            tokens: &tokens,
            directives: &directives,
            declarations,
            uses,
        };
        let (declarations, mut uses) = macros::read(first, path, macros);
        uses.in_macros = macros::definition_uses(source, &tokens, &directives);
        let info = FileInfo::read(source, &tokens, &directives, &declarations);
        Self {
            tokens,
            directives,
            declarations,
            uses,
            info,
        }
    }
}
