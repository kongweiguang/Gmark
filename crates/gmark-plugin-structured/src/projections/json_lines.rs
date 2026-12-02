// @author kongweiguang

//! Real JSON Lines (`FormatId::JSON_LINES`) `DerivedProjectionProvider` and snapshot.
//!
//! Streams records line-by-line from an immutable `DocumentSnapshot`, skipping leading UTF-8 BOM
//! and blank lines, validating each non-empty line with `serde_json`, and retaining bounded raw
//! search text (`search_text`), structured summaries, top-level keys, validation errors, and
//! exact per-record `SourceLocator` byte ranges.

use std::any::Any;
use std::sync::Arc;

use gmark_document_core::{
    DerivedProjectionProvider, DerivedProjectionRequest, DerivedProjectionSnapshot,
    DerivedProjectionStatus, DocumentSnapshot, DocumentViewId, ProjectionCancellation,
    ProjectionError, SourceLocator, ViewDescriptor, ViewFormat,
};

use super::{read_bounded_bytes, truncate_preview, validate_projection_request};

/// Default bounded number of JSONL records materialized in a single projection snapshot.
pub const DEFAULT_JSON_LINES_ITEM_LIMIT: usize = 2_000;
const MAX_SUMMARY_BYTES: usize = 160;
const MAX_SEARCH_TEXT_BYTES: usize = 4_096;
const MAX_TOP_KEYS: usize = 8;
const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

/// High-level JSON value classification for a single JSONL record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JsonLinesValueKind {
    Object,
    Array,
    String,
    Number,
    Boolean,
    Null,
    Invalid,
}

impl JsonLinesValueKind {
    /// Short display badge for UI and status rendering.
    #[must_use]
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Object => "{}",
            Self::Array => "[]",
            Self::String => "str",
            Self::Number => "num",
            Self::Boolean => "bool",
            Self::Null => "null",
            Self::Invalid => "err",
        }
    }
}

/// Structured projection entry for one logical JSON Lines record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsonLinesRecordProjection {
    pub record_index: u64,
    pub line_number: usize,
    pub source: SourceLocator,
    pub kind: JsonLinesValueKind,
    pub summary: Arc<str>,
    /// Bounded raw record text used for complete full-record filtering (never truncated at 4 keys).
    pub search_text: Arc<str>,
    pub top_keys: Arc<[Arc<str>]>,
    pub validation_error: Option<Arc<str>>,
}

/// Real structured snapshot emitted by [`JsonLinesProjectionProvider`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsonLinesProjectionSnapshot {
    pub document_epoch: u64,
    pub revision: u64,
    pub generation: u64,
    pub records: Arc<[JsonLinesRecordProjection]>,
    pub total_records: u64,
    pub valid_records: u64,
    pub invalid_records: u64,
    pub truncated: bool,
    locators: Vec<SourceLocator>,
}

impl JsonLinesProjectionSnapshot {
    /// Returns all projected records in source order.
    #[must_use]
    pub fn records(&self) -> &[JsonLinesRecordProjection] {
        &self.records
    }
}

impl DerivedProjectionSnapshot for JsonLinesProjectionSnapshot {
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

/// Provider building bounded JSONL record projections with per-line streaming validation.
pub struct JsonLinesProjectionProvider {
    descriptor: ViewDescriptor,
}

impl JsonLinesProjectionProvider {
    /// Creates a real JSONL structure projection provider.
    #[must_use]
    pub fn new() -> Self {
        Self {
            descriptor: ViewDescriptor {
                id: DocumentViewId::json_structure(),
                label: Arc::from("JSON Structure"),
                icon: Arc::from("braces"),
                supported_formats: Arc::from([ViewFormat::JsonLines]),
                available: true,
                read_only: false,
                max_items: Some(DEFAULT_JSON_LINES_ITEM_LIMIT),
            },
        }
    }
}

impl Default for JsonLinesProjectionProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl DerivedProjectionProvider for JsonLinesProjectionProvider {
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
        let limit = request.item_limit.max(1);
        let mut records = Vec::new();
        let mut locators = Vec::new();
        let mut total_records = 0u64;
        let mut valid_records = 0u64;
        let mut invalid_records = 0u64;
        let mut truncated = bytes_truncated;

        // Skip leading UTF-8 BOM so line 1 parses cleanly and edits preserve the file's BOM.
        let mut cursor = if bytes.starts_with(UTF8_BOM) {
            UTF8_BOM.len()
        } else {
            0usize
        };
        let mut line_index = 0usize;
        while cursor < bytes.len() {
            if line_index.is_multiple_of(512) && cancellation.is_cancelled() {
                return Err(ProjectionError::Cancelled);
            }
            let next_nl = bytes[cursor..]
                .iter()
                .position(|b| *b == b'\n')
                .map_or(bytes.len(), |offset| cursor + offset + 1);
            let raw_slice = &bytes[cursor..next_nl];
            let content = raw_slice
                .strip_suffix(b"\n")
                .unwrap_or(raw_slice)
                .strip_suffix(b"\r")
                .unwrap_or_else(|| raw_slice.strip_suffix(b"\n").unwrap_or(raw_slice));

            // Blank/whitespace-only lines (middle or trailing) are valid separators in JSONL
            // and must not be flagged as invalid JSON errors.
            let is_blank = content.iter().all(u8::is_ascii_whitespace);
            if !is_blank {
                let record_index = total_records;
                total_records += 1;
                let byte_start = range.start.saturating_add(cursor as u64);
                let byte_end = range.start.saturating_add((cursor + content.len()) as u64);
                let locator = SourceLocator::new(byte_start..byte_end);
                let parsed =
                    parse_jsonl_line(record_index, line_index + 1, locator.clone(), content);
                if parsed.validation_error.is_none() {
                    valid_records += 1;
                } else {
                    invalid_records += 1;
                }
                if records.len() < limit {
                    locators.push(locator);
                    records.push(parsed);
                } else {
                    truncated = true;
                }
            }
            cursor = next_nl;
            line_index += 1;
        }

        Ok(Arc::new(JsonLinesProjectionSnapshot {
            document_epoch: request.document_epoch,
            revision: request.revision,
            generation: request.generation,
            records: records.into(),
            total_records,
            valid_records,
            invalid_records,
            truncated,
            locators,
        }))
    }
}

/// Parses and summarizes one JSONL record line without panicking on invalid UTF-8 or malformed JSON.
pub(crate) fn parse_jsonl_line(
    record_index: u64,
    line_number: usize,
    source: SourceLocator,
    content: &[u8],
) -> JsonLinesRecordProjection {
    let text = String::from_utf8_lossy(content);
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text).trim();
    let search_text: Arc<str> = Arc::from(bounded_raw_slice(trimmed, MAX_SEARCH_TEXT_BYTES));
    if trimmed.is_empty() {
        return JsonLinesRecordProjection {
            record_index,
            line_number,
            source,
            kind: JsonLinesValueKind::Invalid,
            summary: Arc::from(""),
            search_text,
            top_keys: Arc::from([]),
            validation_error: Some(Arc::from("JSON")),
        };
    }
    match serde_json::from_str::<serde_json::Value>(trimmed) {
        Ok(value) => {
            let (kind, top_keys, summary) = summarize_json_value(&value, trimmed);
            JsonLinesRecordProjection {
                record_index,
                line_number,
                source,
                kind,
                summary: Arc::from(summary),
                search_text,
                top_keys: top_keys.into(),
                validation_error: None,
            }
        }
        Err(error) => JsonLinesRecordProjection {
            record_index,
            line_number,
            source,
            kind: JsonLinesValueKind::Invalid,
            summary: Arc::from(truncate_preview(trimmed, MAX_SUMMARY_BYTES)),
            search_text,
            top_keys: Arc::from([]),
            validation_error: Some(Arc::from(error.to_string())),
        },
    }
}

fn bounded_raw_slice(input: &str, max_bytes: usize) -> &str {
    if input.len() <= max_bytes {
        return input;
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    &input[..end]
}

fn summarize_json_value(
    value: &serde_json::Value,
    raw: &str,
) -> (JsonLinesValueKind, Vec<Arc<str>>, String) {
    match value {
        serde_json::Value::Object(map) => {
            let keys: Vec<Arc<str>> = map
                .keys()
                .take(MAX_TOP_KEYS)
                .map(|k| Arc::from(k.as_str()))
                .collect();
            let preview = if map.is_empty() {
                "{}".to_owned()
            } else {
                // Keep original source key ordering and intact numeric tokens via bounded raw slice.
                truncate_preview(raw, MAX_SUMMARY_BYTES)
            };
            (JsonLinesValueKind::Object, keys, preview)
        }
        serde_json::Value::Array(items) => {
            let preview = format!("({}) {}", items.len(), raw);
            (
                JsonLinesValueKind::Array,
                Vec::new(),
                truncate_preview(&preview, MAX_SUMMARY_BYTES),
            )
        }
        serde_json::Value::String(s) => (
            JsonLinesValueKind::String,
            Vec::new(),
            truncate_preview(&format!("\"{s}\""), MAX_SUMMARY_BYTES),
        ),
        serde_json::Value::Number(_) => (
            JsonLinesValueKind::Number,
            Vec::new(),
            truncate_preview(raw, MAX_SUMMARY_BYTES),
        ),
        serde_json::Value::Bool(b) => (JsonLinesValueKind::Boolean, Vec::new(), b.to_string()),
        serde_json::Value::Null => (JsonLinesValueKind::Null, Vec::new(), "null".to_owned()),
    }
}
