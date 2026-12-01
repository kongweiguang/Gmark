// @author kongweiguang

//! Real `DerivedProjectionProvider` implementations for structured formats (BUG-10 fix).
//!
//! Replaces the legacy single-`SourceLocator` placeholder shell with real format-aware
//! projection snapshots for JSON Graph, JSON Lines, Delimited CSV/TSV tables, and Markdown GFM
//! tables. Every provider reads strictly from immutable `DocumentSnapshot`s without GPUI or
//! storage-engine coupling.

mod delimited;
mod json_graph;
mod json_lines;
mod markdown_tables;

use std::ops::Range;
use std::sync::Arc;

use gmark_document_core::{
    DerivedProjectionRequest, DocumentSnapshot, DocumentViewRegistry, ProjectionCancellation,
    ProjectionError, SourceLocator,
};

pub use delimited::{DelimitedTableProjectionProvider, DelimitedTableProjectionSnapshot};
pub use json_graph::{JsonFocusedRoots, JsonGraphProjectionProvider};
pub use json_lines::{
    DEFAULT_JSON_LINES_ITEM_LIMIT, JsonLinesProjectionProvider, JsonLinesProjectionSnapshot,
    JsonLinesRecordProjection, JsonLinesValueKind,
};
pub use markdown_tables::{
    DEFAULT_MARKDOWN_TABLES_ITEM_LIMIT, MarkdownTableProjection, MarkdownTableRowProjection,
    MarkdownTablesProjectionProvider, MarkdownTablesProjectionSnapshot,
};

/// Upper bound for bounded snapshot reads inside derived projection builders (16 MiB).
pub(crate) const MAX_PROJECTION_READ_BYTES: u64 = 16 * 1024 * 1024;

/// Registers all four real structured `DerivedProjectionProvider`s into `registry`.
///
/// `delimiter` configures the default separator for `DelimitedTableProjectionProvider` (`b','`
/// for CSV or `b'\t'` for TSV).
pub fn register_structured_projections(
    registry: &mut DocumentViewRegistry,
    focused_roots: JsonFocusedRoots,
    delimiter: u8,
) {
    let _ = registry.register(Arc::new(JsonGraphProjectionProvider::new(focused_roots)));
    let _ = registry.register(Arc::new(JsonLinesProjectionProvider::new()));
    let _ = registry.register(Arc::new(DelimitedTableProjectionProvider::new(delimiter)));
    let _ = registry.register(Arc::new(MarkdownTablesProjectionProvider::new()));
}

/// Validates cancellation, revision match, and root byte range before building a projection.
pub(crate) fn validate_projection_request(
    document: &dyn DocumentSnapshot,
    request: &DerivedProjectionRequest,
    cancellation: &dyn ProjectionCancellation,
) -> Result<Range<u64>, ProjectionError> {
    if cancellation.is_cancelled() {
        return Err(ProjectionError::Cancelled);
    }
    if document.revision().0 != request.revision {
        return Err(ProjectionError::SourceChanged);
    }
    let locator = request
        .root
        .clone()
        .unwrap_or_else(|| SourceLocator::new(0..document.len()));
    if locator.range.start > locator.range.end || locator.range.end > document.len() {
        return Err(ProjectionError::InvalidSourceRange {
            start: locator.range.start,
            end: locator.range.end,
            len: document.len(),
        });
    }
    Ok(locator.range)
}

/// Reads a bounded slice from `document` while observing cooperative cancellation.
pub(crate) fn read_bounded_bytes(
    document: &dyn DocumentSnapshot,
    range: Range<u64>,
    cancellation: &dyn ProjectionCancellation,
) -> Result<(Vec<u8>, bool), ProjectionError> {
    if cancellation.is_cancelled() {
        return Err(ProjectionError::Cancelled);
    }
    let available = range.end.saturating_sub(range.start);
    let truncated = available > MAX_PROJECTION_READ_BYTES;
    let clamped_end = range
        .start
        .saturating_add(available.min(MAX_PROJECTION_READ_BYTES));
    let mut bytes = Vec::with_capacity((clamped_end.saturating_sub(range.start)) as usize);
    let mut cursor = range.start;
    const CHUNK: u64 = 64 * 1024;
    while cursor < clamped_end {
        if cancellation.is_cancelled() {
            return Err(ProjectionError::Cancelled);
        }
        let next = cursor.saturating_add(CHUNK).min(clamped_end);
        let chunk = document
            .read_range(cursor..next)
            .map_err(|err| ProjectionError::Build(err.to_string()))?;
        bytes.extend_from_slice(&chunk);
        cursor = next;
    }
    Ok((bytes, truncated))
}

/// Truncates a preview string to at most `max_bytes` on a UTF-8 char boundary.
pub(crate) fn truncate_preview(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = input[..end].to_owned();
    out.push('…');
    out
}
