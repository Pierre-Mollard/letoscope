//! What a file declares, and the names of the project, as the editor wants them.

use c_queries::{FoundName, Symbol, SymbolKind};
use gen_lsp_types::{self as lsp, BaseSymbolInformation, DocumentSymbol, WorkspaceSymbol};

use crate::hover::{MOST_SHOWN, shortened};
use crate::text::{Encoding, Text};

pub fn kind_of(kind: SymbolKind) -> lsp::SymbolKind {
    match kind {
        SymbolKind::Function => lsp::SymbolKind::Function,
        SymbolKind::Variable => lsp::SymbolKind::Variable,
        SymbolKind::Macro => lsp::SymbolKind::Constant,
        SymbolKind::Typedef => lsp::SymbolKind::Class,
        SymbolKind::Struct | SymbolKind::Union => lsp::SymbolKind::Struct,
        SymbolKind::Enum => lsp::SymbolKind::Enum,
        SymbolKind::EnumValue => lsp::SymbolKind::EnumMember,
        SymbolKind::Field => lsp::SymbolKind::Field,
    }
}

/// `text` is the one of the file.
pub fn in_file(symbol: Symbol, text: &Text, encoding: Encoding) -> DocumentSymbol {
    let declared = symbol.is_declaration.then(|| "declaration".to_owned());
    let when = symbol
        .when
        .map(|when| format!("when {}", shortened(&when, MOST_SHOWN)));
    let detail = symbol.detail.into_iter().chain(declared).chain(when);
    let detail: Vec<String> = detail.collect();
    let inside = symbol.inside.into_iter();
    let inside: Vec<_> = inside.map(|one| in_file(one, text, encoding)).collect();
    DocumentSymbol::new(
        symbol.name,
        (!detail.is_empty()).then(|| detail.join(", ")),
        kind_of(symbol.kind),
        None,
        None,
        text.range(&symbol.range, encoding),
        text.range(&symbol.word, encoding),
        (!inside.is_empty()).then_some(inside),
    )
}

/// Neovim shows `[Function] push in #if defined(SMP)`.
pub fn in_project(found: FoundName, location: lsp::Location) -> WorkspaceSymbol {
    let when = found
        .when
        .map(|when| format!("#if {}", shortened(&when, MOST_SHOWN)));
    let container: Vec<String> = found.inside.into_iter().chain(when).collect();
    let container = (!container.is_empty()).then(|| container.join(", "));
    WorkspaceSymbol {
        location: location.into(),
        data: None,
        base_symbol_information: BaseSymbolInformation {
            name: found.name,
            kind: kind_of(found.kind),
            tags: None,
            container_name: container,
        },
    }
}
