use crate::declaration::Declarations;
use crate::directive::Directives;
use crate::file_info::FileInfo;
use crate::source::Source;
use crate::token::Token;

/// Everything the parser knows about one file.
#[derive(Debug)]
pub struct CFile {
    pub tokens: Vec<Token>,
    pub directives: Directives,
    pub declarations: Declarations,
    pub info: FileInfo,
}

impl CFile {
    pub fn read(source: &Source) -> Self {
        let tokens = source.tokens();
        let directives = Directives::read(source, &tokens);
        let declarations = Declarations::read(source, &tokens, &directives);
        let info = FileInfo::read(source, &tokens, &directives, &declarations);
        Self {
            tokens,
            directives,
            declarations,
            info,
        }
    }
}
