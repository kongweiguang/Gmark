// @author kongweiguang

//! Thin root-package facade forwarding syntax highlight adapters to `gmark_ui::code_highlight`.

pub(crate) use gmark_ui::code_highlight::{
    CODE_LANGUAGE_MENU_ITEMS, CodeHighlightClass, CodeHighlightResult, CodeHighlightSpan,
    CodeLanguageKey, SourceSyntaxContext, build_source_syntax_contexts, code_highlight_color,
    code_language_for_path, highlight_code_block, highlight_code_block_cancellable,
    project_highlight_result, resolve_code_language_key,
};

#[cfg(test)]
#[path = "../../../../tests/unit/components/markdown/code_highlight.rs"]
mod tests;
