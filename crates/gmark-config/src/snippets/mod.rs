// @author kongweiguang

//! GPUI-independent declarative snippet pack domain model, validation, expansion and registry.

mod expand;
mod io;
mod registry;
mod types;

pub use expand::{
    MAX_SNIPPET_EXPANDED_BYTES, SnippetExpandError, SnippetExpansion, expand_snippet_body,
    snippet_body_uses_selection, try_expand_snippet_body,
};
pub use registry::SnippetRegistry;
pub use types::{
    MAX_SNIPPET_ICON_BYTES, MAX_SNIPPET_ID_BYTES, MAX_SNIPPETS_PER_PACK, SnippetEntry,
    SnippetLoadDiagnostic, SnippetPack, SnippetPackSummary, SnippetReloadReport, SnippetScope,
    SnippetSpec,
};
