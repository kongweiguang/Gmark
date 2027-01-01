// @author kongweiguang

//! GPUI handles unrelated language recognition, folding, formatting, and highlighting of semantic code.

#![forbid(unsafe_code)]

pub mod brackets;
pub mod definition;
mod folding;
mod folding_markdown;
mod folding_structural;
mod formatting;
pub mod highlight;
#[cfg(feature = "code-highlight-core")]
mod highlight_configs;
#[cfg(feature = "code-highlight-core")]
mod highlight_registry;
mod incremental;
pub mod language;
mod language_catalog;
#[cfg(feature = "code-highlight-core")]
mod language_grammars;
mod lexical_delimiters;
pub mod lexical_fallback;
mod lexical_keyword_tables;
mod lexical_keywords;
mod lexical_markup;
mod lexical_scan_utils;
mod lexical_state;
mod range;
mod scope_builder;
#[cfg(feature = "code-highlight-core")]
mod scopes_tree;
mod symbol_format_utils;
mod symbol_patterns;
mod symbol_text_utils;
pub mod symbols;
mod symbols_formats;
mod symbols_structural;
mod symbols_tree;
pub mod syntax_checkpoint;
pub mod syntax_window;

pub use brackets::{
    ScopeHeader, dedup_scope_headers, extract_markdown_scope_headers, extract_scope_headers,
    extract_scope_headers_for_language, extract_scope_headers_for_source,
    find_identifier_occurrences, find_matching_bracket, indent_guide_columns,
};
pub use definition::{
    DefinitionHit, NavigableIdentifier, filter_usage_line_matches, find_local_definitions,
    identifier_at_offset, is_likely_definition_line, navigable_identifier_at_offset,
};
pub use lexical_fallback::{
    highlight_lexical, highlight_lexical_cancellable, highlight_lexical_source,
    supports_lexical_fallback,
};
pub use symbols::{SourceSymbol, SymbolKind, extract_symbols, extract_symbols_cancellable};
pub use syntax_checkpoint::{
    DEFAULT_SYNTAX_CHECKPOINT_CAPACITY, LexicalLineState, SYNTAX_CHECKPOINT_STRIDE,
    SyntaxCheckpointCache, advance_line_state, compute_context_window_start, is_safe_window_start,
    leading_state_prefix, scan_checkpoints_for_lines, state_before_line,
};

pub use folding::{
    FoldKind, FoldRange, fold_ranges, fold_ranges_and_scopes_in_window, fold_ranges_in_window,
};
pub use formatting::{FormatResult, FormatterError, format_json, format_json_lines, format_source};
pub use highlight::{
    HighlightEngine, HighlightResult, HighlightSpan, TokenClass, highlight_fenced_code,
    highlight_source, highlight_source_cancellable,
};
pub use incremental::{IncrementalFoldParser, IncrementalSyntaxSession};
pub use language::{
    ALL_SOURCE_LANGUAGES, FENCE_LANGUAGE_MENU_ITEMS, LANGUAGE_DESCRIPTORS, LanguageDescriptor,
    SourceLanguage, detect_language, detect_language_with_content, resolve_fence_language,
};
pub use range::{ByteRange, ByteRangeError};
pub use syntax_window::{
    SourceSyntaxContext, build_source_syntax_contexts, build_source_syntax_contexts_with_prefix,
    build_source_syntax_contexts_with_state,
};

/// The language identifier remains the same as that of the old source code tools, facilitating a smooth migration for the Wave 2 adapter.
pub type SourceLanguageId = SourceLanguage;
