// @author kongweiguang

use std::{
    collections::VecDeque,
    fmt,
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use gmark_document_core::TypingGroupId;
use thiserror::Error;
use zed_rope::{Point, Rope};

use crate::source_format::{FormatOperation, FormatPatch, SourceFormat};
use crate::{LineEnding, SourceFormatSnapshot, SourceFormatSummary};

static NEXT_CONTENT_STATE: AtomicU64 = AtomicU64::new(1);

/// Allocates a process-wide unique token on every real content change, so an identical state snapshot proves O(1) that content is unmodified.
fn next_content_state() -> u64 {
    NEXT_CONTENT_STATE.fetch_add(1, Ordering::Relaxed)
}

/// Monotonically increasing document version number.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Revision(u64);

impl Revision {
    /// Initial document version.
    pub const INITIAL: Self = Self(0);

    /// Restore the version number from a persisted value.
    pub const fn from_u64(value: u64) -> Self {
        Self(value)
    }

    /// Returns the serializable version value.
    pub const fn get(self) -> u64 {
        self.0
    }

    fn next(self) -> Result<Self, DocumentError> {
        self.0
            .checked_add(1)
            .map(Self)
            .ok_or(DocumentError::RevisionExhausted)
    }
}

/// A UTF-8 byte-range replacement relative to the transaction's starting version.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TextEdit {
    range: Range<usize>,
    replacement: Arc<str>,
}

impl TextEdit {
    /// Creates a byte-range replacement.
    pub fn new(range: Range<usize>, replacement: impl Into<Arc<str>>) -> Self {
        Self {
            range,
            replacement: replacement.into(),
        }
    }

    /// Returns the replacement range in the transaction's starting version.
    pub fn range(&self) -> &Range<usize> {
        &self.range
    }

    /// Returns the replacement text.
    pub fn replacement(&self) -> &str {
        &self.replacement
    }
}

/// A group of text edits against the same base version, ordered ascending by start position.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Transaction {
    base_revision: Revision,
    edits: Vec<TextEdit>,
}

impl Transaction {
    /// Creates a transaction. Edit ranges are validated uniformly at apply time, in case the document has changed since construction.
    pub fn new(base_revision: Revision, edits: Vec<TextEdit>) -> Self {
        Self {
            base_revision,
            edits,
        }
    }

    /// Returns the transaction's base version.
    pub fn base_revision(&self) -> Revision {
        self.base_revision
    }

    /// Returns the ordered edit list.
    pub fn edits(&self) -> &[TextEdit] {
        &self.edits
    }
}

/// Immutable document snapshot, safe to retain for background parsing and export tasks.
#[derive(Clone)]
pub struct DocumentSnapshot {
    revision: Revision,
    source: Rope,
    content_state: u64,
    structural_units: u64,
    checksum: u64,
}

impl fmt::Debug for DocumentSnapshot {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DocumentSnapshot")
            .field("revision", &self.revision)
            .field("len", &self.source.len())
            .finish()
    }
}

impl DocumentSnapshot {
    /// Returns the snapshot version.
    pub fn revision(&self) -> Revision {
        self.revision
    }

    /// Returns the UTF-8 byte length.
    pub fn len(&self) -> usize {
        self.source.len()
    }

    /// Returns whether the snapshot is empty.
    pub fn is_empty(&self) -> bool {
        self.source.is_empty()
    }

    /// Copies text for the given range; edits/text extraction must land on UTF-8 character boundaries and this must not weaken real transaction validation.
    pub fn text_for_range(&self, range: Range<usize>) -> Result<String, DocumentError> {
        validate_range(&self.source, &range)?;
        Ok(self.source.slice(range).to_string())
    }

    /// Reads a raw byte range, allowing chunks to split inside UTF-8 multi-byte characters, for streaming saves, encoding conversion, and
    /// range export. The Rope's bytes_in_range copies by chunk without materializing the whole text; character boundary validation remains
    /// the responsibility of text_for_range and the transaction write path, so raw byte reads are never mistaken for text editing authorization.
    pub fn bytes_for_range(&self, range: Range<usize>) -> Result<Vec<u8>, DocumentError> {
        if range.start > range.end || range.end > self.source.len() {
            return Err(DocumentError::InvalidRange {
                range,
                len: self.source.len(),
            });
        }
        let mut bytes = Vec::with_capacity(range.end - range.start);
        for chunk in self.source.bytes_in_range(range) {
            bytes.extend_from_slice(chunk);
        }
        Ok(bytes)
    }

    /// Returns the full source text.
    pub fn text(&self) -> String {
        self.source.to_string()
    }

    /// Compares normalized source content without materializing a second full copy of the text.
    pub fn matches_text(&self, text: &str) -> bool {
        self.source.len() == text.len()
            && self.source.chunks().flat_map(str::bytes).eq(text.bytes())
    }

    /// Materializes this immutable snapshot and restores its persisted byte format.
    ///
    /// Intended for background save workers so Rope traversal and line-ending
    /// expansion never need to run on the UI thread.
    pub fn formatted_text_and_bytes(
        &self,
        format: SourceFormatSnapshot,
    ) -> Option<(String, Vec<u8>)> {
        let text = self.source.to_string();
        let format = SourceFormat::from_normalized(&text, format)?;
        let bytes = format.serialized_bytes(&text);
        Some((text, bytes))
    }
}

impl gmark_document_core::DocumentSnapshot for DocumentSnapshot {
    fn revision(&self) -> gmark_document_core::DocumentRevision {
        gmark_document_core::DocumentRevision(self.revision.get())
    }

    fn len(&self) -> u64 {
        u64::try_from(self.source.len()).unwrap_or(u64::MAX)
    }

    fn read_range(&self, range: Range<u64>) -> Result<Vec<u8>, gmark_document_core::SnapshotError> {
        let len = u64::try_from(DocumentSnapshot::len(self)).unwrap_or(u64::MAX);
        if range.start > range.end || range.end > len {
            return Err(gmark_document_core::SnapshotError::InvalidRange {
                start: range.start,
                end: range.end,
                len,
            });
        }
        let start = usize::try_from(range.start)
            .map_err(|_| gmark_document_core::SnapshotError::RangeTooLarge)?;
        let end = usize::try_from(range.end)
            .map_err(|_| gmark_document_core::SnapshotError::RangeTooLarge)?;
        // The snapshot contract provides raw bytes; fixed-chunk streaming reads may split inside UTF-8 characters. text_for_range
        // is intentionally not used here, to avoid misapplying document text boundaries to byte-stream chunking for save/encoding.
        self.bytes_for_range(start..end)
            .map_err(|error| gmark_document_core::SnapshotError::Read(error.to_string()))
    }
}

#[derive(Clone)]
struct HistoryEntry {
    forward: Vec<TextEdit>,
    inverse: Vec<TextEdit>,
    format_patch: FormatPatch,
    typing: Option<TypingHistorySpan>,
    content_before: u64,
    content_after: u64,
}

#[derive(Clone, Copy)]
struct TypingHistorySpan {
    group_id: TypingGroupId,
    inserted_end: usize,
    can_continue: bool,
}

/// Source-first document, owning revisions, transactions, and undo/redo history.
#[derive(Clone)]
pub struct SourceDocument {
    revision: Revision,
    source: Rope,
    source_format: SourceFormat,
    undo: VecDeque<HistoryEntry>,
    redo: Vec<HistoryEntry>,
    active_typing_group: Option<TypingGroupId>,
    history_limit: usize,
    structural_units: u64,
    checksum: u64,
    content_state: u64,
}

impl SourceDocument {
    /// Default number of transaction groups retained.
    pub const DEFAULT_HISTORY_LIMIT: usize = 200;

    /// Creates a document from UTF-8 text.
    pub fn new(text: &str) -> Self {
        Self::with_history_limit(text, Self::DEFAULT_HISTORY_LIMIT)
    }

    /// Creates a document from UTF-8 text with a specified maximum number of undo groups.
    pub fn with_history_limit(text: &str, history_limit: usize) -> Self {
        let (text, source_format) = SourceFormat::parse(text);
        let (structural_units, checksum) = initial_metrics(&text);
        Self {
            revision: Revision::INITIAL,
            source: Rope::from(text),
            source_format,
            undo: VecDeque::new(),
            redo: Vec::new(),
            active_typing_group: None,
            history_limit,
            structural_units,
            checksum,
            content_state: next_content_state(),
        }
    }

    /// Restores a document from LF-normalized source and a format snapshot.
    pub fn from_normalized(
        text: &str,
        format: SourceFormatSnapshot,
        history_limit: usize,
    ) -> Option<Self> {
        let source_format = SourceFormat::from_normalized(text, format)?;
        let (structural_units, checksum) = initial_metrics(text);
        Some(Self {
            revision: Revision::INITIAL,
            source: Rope::from(text),
            source_format,
            undo: VecDeque::new(),
            redo: Vec::new(),
            active_typing_group: None,
            history_limit,
            structural_units,
            checksum,
            content_state: next_content_state(),
        })
    }

    /// Returns the current version.
    pub fn revision(&self) -> Revision {
        self.revision
    }

    /// Installing an externally coordinated revision also clears history and typing groups, forbidding old-content groups from crossing the session boundary.
    pub fn set_revision(&mut self, revision: Revision) {
        self.revision = revision;
        self.undo.clear();
        self.redo.clear();
        self.break_typing_group();
    }

    /// A metadata revision keeps content undo entries but closes typing groups, so commands like encoding changes cannot interleave consecutive keystrokes.
    pub fn advance_revision(&mut self) -> Result<Revision, DocumentError> {
        self.break_typing_group();
        let next_revision = self.revision.next()?;
        self.revision = next_revision;
        Ok(next_revision)
    }

    /// Returns the current immutable snapshot.
    pub fn snapshot(&self) -> DocumentSnapshot {
        DocumentSnapshot {
            revision: self.revision,
            source: self.source.clone(),
            content_state: self.content_state,
            structural_units: self.structural_units,
            checksum: self.checksum,
        }
    }

    /// Compares the current Rope content with an immutable snapshot; identical state tokens directly prove equality, differing length, structural counts, or
    /// lightweight checksums directly rule it out, and only when all lightweight metrics match but the state tokens differ (branch reconvergence or checksum collision)
    /// does it fall back to chunk-by-chunk exact comparison.
    pub fn content_matches_snapshot(&self, snapshot: &DocumentSnapshot) -> bool {
        if self.content_state == snapshot.content_state {
            return true;
        }
        if self.source.len() != snapshot.source.len()
            || self.structural_units != snapshot.structural_units
            || self.checksum != snapshot.checksum
        {
            return false;
        }
        self.source
            .chunks()
            .flat_map(str::bytes)
            .eq(snapshot.source.chunks().flat_map(str::bytes))
    }

    /// Compares the current Rope with text the caller already has, avoiding copying the entire document for a dirty check.
    pub fn content_matches_text(&self, text: &str) -> bool {
        self.source.len() == text.len()
            && self.source.chunks().flat_map(str::bytes).eq(text.bytes())
    }

    /// Returns the full source text.
    pub fn text(&self) -> String {
        self.source.to_string()
    }

    /// Returns the actual bytes to save, with the original BOM and per-line ending styles.
    pub fn serialized_bytes(&self) -> Vec<u8> {
        self.source_format
            .serialized_bytes(&self.source.to_string())
    }

    /// Generates save bytes from caller-materialized current normalized source, avoiding repeated Rope copies for long documents.
    ///
    /// The byte content must be verified identical to the current Rope; comparing only length and newline counts could miss same-length rewrites that mismatch line endings.
    pub fn serialized_bytes_for_text(&self, normalized: &str) -> Option<Vec<u8>> {
        if normalized.len() != self.source.len()
            || normalized.bytes().filter(|byte| *byte == b'\n').count()
                != self.source_format.ending_count()
            || !self.content_matches_text(normalized)
        {
            return None;
        }
        Some(self.source_format.serialized_bytes(normalized))
    }

    /// Returns the source format snapshot that the recovery log can persist.
    pub fn source_format(&self) -> SourceFormatSnapshot {
        self.source_format.snapshot()
    }

    /// Returns a format summary that does not copy the per-line ending map, suitable for per-frame read paths like the status bar.
    pub fn source_format_summary(&self) -> SourceFormatSummary {
        self.source_format.summary()
    }

    /// Replaces the current format with a format snapshot from the recovery log or editor history.
    /// Reuses the Rope's O(1) line summary to validate the newline count, avoiding copying the whole document just for format validation.
    pub fn restore_source_format(&mut self, format: SourceFormatSnapshot) -> bool {
        let newline_count = self.source.max_point().row as usize;
        let Some(format) = SourceFormat::from_normalized_with_newlines(format, newline_count)
        else {
            return false;
        };
        self.source_format = format;
        true
    }

    /// Restores the format and commits it as an undoable revision. Recovery-log replay still uses
    /// the revision-free entry point [`restore_source_format`], so the open phase does not change the content generation.
    pub fn restore_source_format_transaction(
        &mut self,
        format: SourceFormatSnapshot,
    ) -> Result<Option<DocumentSnapshot>, DocumentError> {
        self.break_typing_group();
        let newline_count = self.source.max_point().row as usize;
        let Some(next_format) = SourceFormat::from_normalized_with_newlines(format, newline_count)
        else {
            return Ok(None);
        };
        let current = self.source_format.snapshot();
        let next_snapshot = next_format.snapshot();
        if current == next_snapshot {
            return Ok(None);
        }
        let next_revision = self.revision.next()?;
        let format_patch = FormatPatch {
            operations: vec![FormatOperation {
                newline_index: 0,
                removed: current.endings,
                inserted: next_snapshot.endings.clone(),
            }],
            dominant_override: Some((current.dominant, next_snapshot.dominant)),
        };
        self.source_format = next_format;
        self.revision = next_revision;
        let content_state = self.content_state;
        self.record_undo(HistoryEntry {
            forward: Vec::new(),
            inverse: Vec::new(),
            format_patch,
            typing: None,
            content_before: content_state,
            content_after: content_state,
        });
        self.redo.clear();
        Ok(Some(self.snapshot()))
    }

    /// Explicitly normalizes all line endings to the target style and allocates a new revision as an undoable format transaction.
    pub fn normalize_line_endings(
        &mut self,
        ending: LineEnding,
    ) -> Result<Option<DocumentSnapshot>, DocumentError> {
        self.break_typing_group();
        let Some(format_patch) = self.source_format.normalization_patch(ending) else {
            return Ok(None);
        };
        let next_revision = self.revision.next()?;
        self.source_format.apply(&format_patch);
        self.revision = next_revision;
        let content_state = self.content_state;
        self.record_undo(HistoryEntry {
            forward: Vec::new(),
            inverse: Vec::new(),
            format_patch,
            typing: None,
            content_before: content_state,
            content_after: content_state,
        });
        self.redo.clear();
        Ok(Some(self.snapshot()))
    }

    /// Returns the current UTF-8 byte length without materializing the Rope text.
    pub fn len(&self) -> usize {
        self.source.len()
    }

    /// Returns whether the current document is empty.
    pub fn is_empty(&self) -> bool {
        self.source.is_empty()
    }

    /// Reuses zed_rope's max_point line summary, avoiding maintaining a full line-range array for ordinary editing.
    pub fn line_count(&self) -> u64 {
        u64::from(self.source.max_point().row).saturating_add(1)
    }

    /// Safely derives logical line ranges from the Rope's line-start offsets, including trailing newlines and preserving a trailing empty line.
    pub fn line_range(&self, line: u64) -> Option<Range<u64>> {
        let max_row = self.source.max_point().row;
        let row = u32::try_from(line).ok()?;
        if row > max_row {
            return None;
        }
        let start = if row == 0 {
            0
        } else {
            self.source.point_to_offset(Point::new(row, 0)) as u64
        };
        let end = if row < max_row {
            self.source.point_to_offset(Point::new(row + 1, 0)) as u64
        } else {
            self.len() as u64
        };
        Some(start..end)
    }

    /// Uses the Rope's UTF-8 byte offset to row/column mapping; the line number equals the number of newlines before the offset.
    pub fn line_for_offset(&self, offset: u64) -> Option<u64> {
        let offset = usize::try_from(offset).ok()?;
        if offset > self.source.len() {
            return None;
        }
        Some(u64::from(self.source.offset_to_point(offset).row))
    }

    /// Returns the structural symbol count maintained incrementally by actual inserted/removed fragments, avoiding a full rescan on every read.
    pub fn structural_units(&self) -> u64 {
        self.structural_units
    }

    /// Returns whether undo is currently possible.
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    /// Returns whether redo is currently possible.
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// A normal transaction always ends the typing group; the coordinate validation and atomic apply contract remain unchanged.
    pub fn apply_transaction(
        &mut self,
        transaction: Transaction,
    ) -> Result<DocumentSnapshot, DocumentError> {
        self.apply_transaction_with_group(transaction, None)
    }

    /// Only merges consecutive input explicitly marked by the Controller into the same undo entry; normal calls keep independent history.
    pub fn apply_typing_transaction(
        &mut self,
        transaction: Transaction,
        group_id: TypingGroupId,
    ) -> Result<DocumentSnapshot, DocumentError> {
        self.apply_transaction_with_group(transaction, Some(group_id))
    }

    /// Within a group only adjacent insertions after a single replacement are merged, so generic transaction composition cannot alter format and coordinate semantics.
    /// When content changes, the lightweight checksum and structural counts are updated and a new state token allocated; edits with no actual byte change
    /// keep the original token, letting the dirty fast path recognize the unmodified state without a full-text comparison.
    fn apply_transaction_with_group(
        &mut self,
        transaction: Transaction,
        group_id: Option<TypingGroupId>,
    ) -> Result<DocumentSnapshot, DocumentError> {
        if transaction.base_revision != self.revision {
            self.break_typing_group();
            return Err(DocumentError::StaleRevision {
                expected: self.revision,
                actual: transaction.base_revision,
            });
        }

        if let Err(error) = validate_edits(&self.source, &transaction.edits) {
            self.break_typing_group();
            return Err(error);
        }
        if transaction.edits.is_empty() {
            self.break_typing_group();
            return Ok(self.snapshot());
        }

        let next_revision = match self.revision.next() {
            Ok(revision) => revision,
            Err(error) => {
                self.break_typing_group();
                return Err(error);
            }
        };
        let inverse = match build_inverse_edits(&self.source, &transaction.edits) {
            Ok(inverse) => inverse,
            Err(error) => {
                self.break_typing_group();
                return Err(error);
            }
        };
        let format_patch = self
            .source_format
            .build_patch(&self.source, &transaction.edits);
        let content_before = self.content_state;
        let content_changed = self.apply_edits(&transaction.edits);
        let content_after = if content_changed {
            next_content_state()
        } else {
            content_before
        };
        self.content_state = content_after;
        self.source_format.apply(&format_patch);
        self.revision = next_revision;
        let typing =
            group_id.and_then(|group_id| typing_span_for_edits(group_id, &transaction.edits));
        let entry = HistoryEntry {
            forward: transaction.edits,
            inverse,
            format_patch,
            typing,
            content_before,
            content_after,
        };
        if let Some(group_id) = group_id {
            let merged = if self.active_typing_group == Some(group_id) {
                self.undo
                    .back()
                    .and_then(|previous| merge_adjacent_typing_entry(previous, &entry, group_id))
            } else {
                None
            };
            if let Some(merged) = merged {
                if let Some(previous) = self.undo.back_mut() {
                    *previous = merged;
                }
            } else {
                self.record_undo(entry);
            }
            self.active_typing_group = typing
                .filter(|span| span.can_continue)
                .map(|span| span.group_id);
        } else {
            self.break_typing_group();
            self.record_undo(entry);
        }
        self.redo.clear();
        Ok(self.snapshot())
    }

    /// Closes typing groups before undo, ensuring reused old IDs cannot rewrite undone history boundaries.
    /// Inverse edits also drive the lightweight checksum and structural counts, and restore the history entry's state token, so undoing back to the baseline is O(1) to prove clean.
    pub fn undo(&mut self) -> Result<Option<DocumentSnapshot>, DocumentError> {
        self.break_typing_group();
        let Some(entry) = self.undo.back().cloned() else {
            return Ok(None);
        };
        let next_revision = self.revision.next()?;
        validate_edits(&self.source, &entry.inverse)?;
        self.apply_edits(&entry.inverse);
        self.source_format.apply_inverse(&entry.format_patch);
        self.content_state = entry.content_before;
        self.undo.pop_back();
        self.redo.push(entry);
        self.revision = next_revision;
        Ok(Some(self.snapshot()))
    }

    /// Redo preserves the merged single transaction but closes typing groups so new keystrokes cannot rejoin old history.
    /// Redo restores that history entry's post-commit state token, avoiding repeated full-text comparisons of historical content.
    pub fn redo(&mut self) -> Result<Option<DocumentSnapshot>, DocumentError> {
        self.break_typing_group();
        let Some(entry) = self.redo.last().cloned() else {
            return Ok(None);
        };
        let next_revision = self.revision.next()?;
        validate_edits(&self.source, &entry.forward)?;
        self.apply_edits(&entry.forward);
        self.source_format.apply(&entry.format_patch);
        self.content_state = entry.content_after;
        self.redo.pop();
        self.record_undo(entry);
        self.revision = next_revision;
        Ok(Some(self.snapshot()))
    }

    /// Applies edits in reverse source-coordinate order while maintaining the structural symbol count, lightweight byte checksum, and Rope.
    /// Only reads replaced fragments, never scanning unedited content; the return value reports whether byte content actually changed,
    /// letting the caller decide whether to allocate a new content state token.
    fn apply_edits(&mut self, edits: &[TextEdit]) -> bool {
        let mut content_changed = false;
        for edit in edits.iter().rev() {
            let (removed_units, removed_checksum, edit_changed) =
                analyze_removed_range(&self.source, edit.range(), edit.replacement());
            content_changed |= edit_changed;
            let (inserted_units, inserted_checksum) = fragment_metrics(edit.replacement().bytes());
            self.structural_units = self
                .structural_units
                .saturating_sub(removed_units)
                .saturating_add(inserted_units);
            self.checksum = self
                .checksum
                .wrapping_sub(removed_checksum)
                .wrapping_add(inserted_checksum);
            self.source
                .replace(edit.range().clone(), edit.replacement());
        }
        content_changed
    }

    /// Only closes the typing merge window without clearing undoable content.
    pub fn break_typing_group(&mut self) {
        self.active_typing_group = None;
    }

    fn record_undo(&mut self, entry: HistoryEntry) {
        if self.history_limit == 0 {
            return;
        }
        if self.undo.len() == self.history_limit {
            self.undo.pop_front();
        }
        self.undo.push_back(entry);
    }
}

/// Only allows continued merging after a single single-line replacement, preventing multi-edit transactions or newline format changes from propagating across typing groups.
fn typing_span_for_edits(group_id: TypingGroupId, edits: &[TextEdit]) -> Option<TypingHistorySpan> {
    let [edit] = edits else {
        return None;
    };
    Some(TypingHistorySpan {
        group_id,
        inserted_end: edit.range.start.checked_add(edit.replacement.len())?,
        can_continue: !edit.replacement.is_empty()
            && !edit.replacement.contains('\r')
            && !edit.replacement.contains('\n'),
    })
}

/// Merges the group-head replacement with subsequent tail insertions, keeping the group-head inverse text, format patch, and first/last content state tokens for a single undo restore.
fn merge_adjacent_typing_entry(
    previous: &HistoryEntry,
    next: &HistoryEntry,
    group_id: TypingGroupId,
) -> Option<HistoryEntry> {
    let previous_typing = previous.typing?;
    let next_typing = next.typing?;
    let [previous_forward] = previous.forward.as_slice() else {
        return None;
    };
    let [previous_inverse] = previous.inverse.as_slice() else {
        return None;
    };
    let [next_forward] = next.forward.as_slice() else {
        return None;
    };
    let [next_inverse] = next.inverse.as_slice() else {
        return None;
    };
    if previous_typing.group_id != group_id
        || next_typing.group_id != group_id
        || !previous_typing.can_continue
        || !next_typing.can_continue
        || !next_forward.range.is_empty()
        || next_forward.replacement.is_empty()
        || !next_inverse.replacement.is_empty()
        || next_forward.range.start != previous_typing.inserted_end
        || next_inverse.range != (next_forward.range.start..next_typing.inserted_end)
    {
        return None;
    }
    let combined_len = previous_forward
        .replacement
        .len()
        .checked_add(next_forward.replacement.len())?;
    let combined_end = previous_forward.range.start.checked_add(combined_len)?;
    let mut replacement = String::with_capacity(combined_len);
    replacement.push_str(&previous_forward.replacement);
    replacement.push_str(&next_forward.replacement);

    Some(HistoryEntry {
        forward: vec![TextEdit::new(
            previous_forward.range.clone(),
            Arc::<str>::from(replacement),
        )],
        inverse: vec![TextEdit::new(
            previous_forward.range.start..combined_end,
            previous_inverse.replacement.clone(),
        )],
        format_patch: previous.format_patch.clone(),
        typing: Some(next_typing),
        content_before: previous.content_before,
        content_after: next.content_after,
    })
}

mod edits;
pub use edits::DocumentError;
use edits::{
    analyze_removed_range, build_inverse_edits, fragment_metrics, initial_metrics, validate_edits,
    validate_range,
};
