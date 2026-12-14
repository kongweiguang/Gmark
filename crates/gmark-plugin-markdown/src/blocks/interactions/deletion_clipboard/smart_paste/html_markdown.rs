// @author kongweiguang

//! Thin smart-paste wrapper over the shared bounded HTML5ever token-stream
//! converter in `gmark-markdown`; no HTML parsing lives in this crate.

use super::MAX_PASTE_INPUT_BYTES;

/// Why an HTML fragment could not be converted safely.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HtmlConvertError {
    ResourceLimit,
    Empty,
}

/// Work bounds forwarded to the shared streaming converter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct HtmlConvertLimits {
    pub max_output_bytes: usize,
    pub max_depth: usize,
    pub max_nodes: usize,
    pub max_table_cells: usize,
}

impl Default for HtmlConvertLimits {
    fn default() -> Self {
        Self {
            max_output_bytes: MAX_PASTE_INPUT_BYTES,
            max_depth: 128,
            max_nodes: 100_000,
            max_table_cells: 10_000,
        }
    }
}

/// Converts one validated HTML fragment through the shared streaming model.
pub(super) fn convert_html_fragment(input: &str) -> Result<String, HtmlConvertError> {
    convert_with_limits(input, HtmlConvertLimits::default())
}

/// Forwards caller-supplied budgets so tests can verify bounds cheaply.
pub(super) fn convert_with_limits(
    input: &str,
    limits: HtmlConvertLimits,
) -> Result<String, HtmlConvertError> {
    let shared_limits = gmark_markdown::HtmlPasteLimits {
        max_input_bytes: MAX_PASTE_INPUT_BYTES,
        max_output_bytes: limits.max_output_bytes,
        max_tokens: limits.max_nodes,
        max_depth: limits.max_depth,
        max_table_cells: limits.max_table_cells,
    };
    gmark_markdown::html_fragment_to_markdown(input, shared_limits).map_err(|error| match error {
        gmark_markdown::HtmlPasteError::Empty => HtmlConvertError::Empty,
        _ => HtmlConvertError::ResourceLimit,
    })
}

/// Re-exports the shared label escaping for URL smart-paste conversions.
pub(super) fn escape_link_label(value: &str) -> String {
    gmark_markdown::escape_markdown_link_label(value)
}

/// Re-exports the shared destination escaping for URL smart-paste conversions.
pub(super) fn escape_destination(value: &str) -> String {
    gmark_markdown::escape_markdown_destination(value)
}
