// @author kongweiguang

//! Real GFM Markdown Tables `DerivedProjectionProvider` and snapshot (BUG-10 fix).
//!
//! Scans an immutable `DocumentSnapshot` once (skipping fenced code blocks), extracts every GFM
//! pipe table with its header cells, row cells, and exact source byte ranges.

use std::any::Any;
use std::ops::Range;
use std::sync::Arc;

use gmark_document_core::{
    DerivedProjectionProvider, DerivedProjectionRequest, DerivedProjectionSnapshot,
    DerivedProjectionStatus, DocumentSnapshot, DocumentViewId, ProjectionCancellation,
    ProjectionError, SourceLocator, ViewDescriptor, ViewFormat,
};

use super::{read_bounded_bytes, validate_projection_request};

/// Default maximum total rows materialized across all tables in a Markdown snapshot.
pub const DEFAULT_MARKDOWN_TABLES_ITEM_LIMIT: usize = 2_000;

/// Single parsed body row inside a GFM pipe table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownTableRowProjection {
    pub row_index: u64,
    pub source_line: usize,
    pub source: SourceLocator,
    pub cells: Arc<[Arc<str>]>,
}

/// Complete projection of one GFM table found in a Markdown document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownTableProjection {
    pub table_index: usize,
    pub header_line: usize,
    pub source: SourceLocator,
    pub headers: Arc<[Arc<str>]>,
    pub row_count: u64,
    pub rows: Arc<[MarkdownTableRowProjection]>,
}

/// Real structured snapshot emitted by [`MarkdownTablesProjectionProvider`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownTablesProjectionSnapshot {
    pub document_epoch: u64,
    pub revision: u64,
    pub generation: u64,
    pub tables: Arc<[MarkdownTableProjection]>,
    pub truncated: bool,
    locators: Vec<SourceLocator>,
}

impl MarkdownTablesProjectionSnapshot {
    /// Returns all discovered GFM tables in document order.
    #[must_use]
    pub fn tables(&self) -> &[MarkdownTableProjection] {
        &self.tables
    }
}

impl DerivedProjectionSnapshot for MarkdownTablesProjectionSnapshot {
    fn document_epoch(&self) -> u64 {
        self.document_epoch
    }

    fn revision(&self) -> u64 {
        self.revision
    }

    fn generation(&self) -> u64 {
        self.generation
    }

    fn status(&self) -> DerivedProjectionStatus {
        if self.truncated {
            DerivedProjectionStatus::LimitExceeded
        } else {
            DerivedProjectionStatus::Ready
        }
    }

    fn source_locators(&self) -> &[SourceLocator] {
        &self.locators
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Real projection provider discovering GFM pipe tables directly from a `DocumentSnapshot`.
pub struct MarkdownTablesProjectionProvider {
    descriptor: ViewDescriptor,
}

impl MarkdownTablesProjectionProvider {
    /// Creates a real Markdown Tables projection provider.
    #[must_use]
    pub fn new() -> Self {
        Self {
            descriptor: ViewDescriptor {
                id: DocumentViewId::markdown_tables(),
                label: Arc::from("Markdown Tables"),
                icon: Arc::from("table"),
                supported_formats: Arc::from([ViewFormat::Markdown]),
                available: true,
                read_only: false,
                max_items: Some(DEFAULT_MARKDOWN_TABLES_ITEM_LIMIT),
            },
        }
    }
}

impl Default for MarkdownTablesProjectionProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl DerivedProjectionProvider for MarkdownTablesProjectionProvider {
    fn descriptor(&self) -> &ViewDescriptor {
        &self.descriptor
    }

    fn build(
        &self,
        document: &dyn DocumentSnapshot,
        request: &DerivedProjectionRequest,
        cancellation: &dyn ProjectionCancellation,
    ) -> Result<Arc<dyn DerivedProjectionSnapshot>, ProjectionError> {
        let range = validate_projection_request(document, request, cancellation)?;
        let (bytes, bytes_truncated) = read_bounded_bytes(document, range.clone(), cancellation)?;
        let row_budget = request.item_limit.max(1);
        let lines = split_line_spans(&bytes, range.start);

        let mut tables = Vec::new();
        let mut locators = Vec::new();
        let mut fence: Option<(u8, usize)> = None;
        let mut materialized_rows = 0usize;
        let mut truncated = bytes_truncated;

        let mut idx = 0usize;
        while idx < lines.len() {
            if idx.is_multiple_of(512) && cancellation.is_cancelled() {
                return Err(ProjectionError::Cancelled);
            }
            let prev_in_fence =
                update_fence_state(lines[idx].content(&bytes, range.start), &mut fence);
            if prev_in_fence || idx + 1 >= lines.len() {
                idx += 1;
                continue;
            }
            let next_line = lines[idx + 1].content(&bytes, range.start);
            let mut probe_fence = fence;
            let next_in_fence = update_fence_state(next_line, &mut probe_fence);
            if next_in_fence || !could_be_delimiter_row(next_line) {
                idx += 1;
                continue;
            }

            let header_text = String::from_utf8_lossy(lines[idx].content(&bytes, range.start));
            let delim_text = String::from_utf8_lossy(next_line);
            let headers = split_markdown_row(&header_text);
            let delimiters = split_markdown_row(&delim_text);
            if headers.len() < 2
                || delimiters.len() != headers.len()
                || !delimiters.iter().all(|cell| is_delimiter_cell(cell))
            {
                idx += 1;
                continue;
            }

            fence = probe_fence;
            let header_line = idx;
            let table_start = lines[idx].byte_range.start;
            let mut table_end = lines[idx + 1].byte_range.end;
            let mut rows = Vec::new();
            let mut row_count = 0u64;
            let mut row_cursor = idx + 2;

            while row_cursor < lines.len() {
                if row_cursor.is_multiple_of(512) && cancellation.is_cancelled() {
                    return Err(ProjectionError::Cancelled);
                }
                let row_bytes = lines[row_cursor].content(&bytes, range.start);
                let mut row_fence = fence;
                let row_in_fence = update_fence_state(row_bytes, &mut row_fence);
                if row_in_fence || is_blank_line(row_bytes) {
                    break;
                }
                let row_text = String::from_utf8_lossy(row_bytes);
                let mut cells = split_markdown_row(&row_text);
                if cells.len() < 2 {
                    break;
                }
                cells.resize(headers.len(), String::new());
                let row_locator = SourceLocator::new(lines[row_cursor].byte_range.clone());
                table_end = lines[row_cursor].byte_range.end;
                if materialized_rows < row_budget {
                    rows.push(MarkdownTableRowProjection {
                        row_index: row_count,
                        source_line: row_cursor,
                        source: row_locator.clone(),
                        cells: cells.into_iter().map(Arc::from).collect::<Vec<_>>().into(),
                    });
                    locators.push(row_locator);
                    materialized_rows += 1;
                } else {
                    truncated = true;
                }
                row_count += 1;
                row_cursor += 1;
            }

            let table_locator = SourceLocator::new(table_start..table_end);
            locators.push(table_locator.clone());
            tables.push(MarkdownTableProjection {
                table_index: tables.len(),
                header_line,
                source: table_locator,
                headers: headers
                    .into_iter()
                    .map(Arc::from)
                    .collect::<Vec<_>>()
                    .into(),
                row_count,
                rows: rows.into(),
            });
            idx = row_cursor;
        }

        Ok(Arc::new(MarkdownTablesProjectionSnapshot {
            document_epoch: request.document_epoch,
            revision: request.revision,
            generation: request.generation,
            tables: tables.into(),
            truncated,
            locators,
        }))
    }
}

struct LineSpan {
    byte_range: Range<u64>,
    content_len: usize,
}

impl LineSpan {
    fn content<'a>(&self, bytes: &'a [u8], base: u64) -> &'a [u8] {
        let start = self.byte_range.start.saturating_sub(base) as usize;
        let end = start.saturating_add(self.content_len).min(bytes.len());
        &bytes[start..end]
    }
}

fn split_line_spans(bytes: &[u8], base: u64) -> Vec<LineSpan> {
    let mut spans = Vec::new();
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        let next_nl = bytes[cursor..]
            .iter()
            .position(|b| *b == b'\n')
            .map_or(bytes.len(), |offset| cursor + offset + 1);
        let raw = &bytes[cursor..next_nl];
        let trimmed = raw
            .strip_suffix(b"\n")
            .unwrap_or(raw)
            .strip_suffix(b"\r")
            .unwrap_or_else(|| raw.strip_suffix(b"\n").unwrap_or(raw));
        spans.push(LineSpan {
            byte_range: base.saturating_add(cursor as u64)..base.saturating_add(next_nl as u64),
            content_len: trimmed.len(),
        });
        cursor = next_nl;
    }
    spans
}

fn update_fence_state(line: &[u8], fence: &mut Option<(u8, usize)>) -> bool {
    let trimmed = trim_leading_ascii_space(line);
    let Some(&marker) = trimmed.first() else {
        return fence.is_some();
    };
    if marker != b'`' && marker != b'~' {
        return fence.is_some();
    }
    let run = trimmed.iter().take_while(|&&b| b == marker).count();
    if run < 3 {
        return fence.is_some();
    }
    match *fence {
        None => {
            *fence = Some((marker, run));
            true
        }
        Some((active_marker, active_len)) => {
            if active_marker == marker && run >= active_len {
                *fence = None;
            }
            true
        }
    }
}

fn trim_leading_ascii_space(bytes: &[u8]) -> &[u8] {
    let mut idx = 0;
    while idx < bytes.len() && matches!(bytes[idx], b' ' | b'\t') {
        idx += 1;
    }
    &bytes[idx..]
}

fn is_blank_line(bytes: &[u8]) -> bool {
    bytes.iter().all(|b| b.is_ascii_whitespace())
}

fn could_be_delimiter_row(bytes: &[u8]) -> bool {
    bytes.contains(&b'-') && bytes.contains(&b'|')
}

fn split_markdown_row(line: &str) -> Vec<String> {
    let trimmed = line.trim();
    if !trimmed.contains('|') {
        return Vec::new();
    }
    let stripped = trimmed
        .strip_prefix('|')
        .unwrap_or(trimmed)
        .strip_suffix('|')
        .unwrap_or_else(|| trimmed.strip_prefix('|').unwrap_or(trimmed));
    stripped
        .split('|')
        .map(|cell| cell.trim().to_owned())
        .collect()
}

fn is_delimiter_cell(cell: &str) -> bool {
    let trimmed = cell.trim();
    if trimmed.is_empty() {
        return false;
    }
    let inner = trimmed
        .strip_prefix(':')
        .unwrap_or(trimmed)
        .strip_suffix(':')
        .unwrap_or_else(|| trimmed.strip_prefix(':').unwrap_or(trimmed));
    !inner.is_empty() && inner.bytes().all(|b| b == b'-')
}
