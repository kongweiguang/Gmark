// @author kongweiguang

//! The reusable document difference model and domain validation before merging.
//!
//! This module only handles immutable UTF-8 snapshots, pure differential calculations, block
//! selection previews, and draft shared document transactions. It does not render interfaces,
//! perform disk I/O, or directly modify shared documents. All merge edits use the UTF-8 byte range
//! from the baseline snapshot, and bind the original revision, document identity, and file
//! identity. The results of the degrade operation can only be viewed in read-only mode; merge
//! transactions cannot be created to avoid returning potentially useful results after exceeding the
//! budget or canceling the operation.

use std::borrow::Cow;
use std::fmt;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gmark_document_core::{
    DocumentMutationMap, DocumentRevision, SourceEdit, SourceSelection, Transaction,
};
use gmark_document_runtime::{DocumentId, FileIdentity};

mod review;
mod tab;
mod tab_save;
mod tab_view;

pub use review::{
    BoundWriteError, DiffCapture, DiffReview, DiffScenario, DocumentDiffHost, OversizeSummary,
    degraded_oversize_outcome,
};
pub use tab::ConflictDiffRequest;
pub use tab_save::{
    ConflictDiffPort, ConflictDiffPortHandle, ConflictSaveError, ConflictSaveOutcome,
    ConflictSaveRequest,
};
pub use tab_view::{
    conflict_diff_origin_document_id, has_unsaved_draft, is_conflict_diff_item,
    mark_conflict_diff_stale, open_or_focus_conflict_diff,
};

/// Default difference budget: It restricts the input size, search range, workload, and output
/// summary. This helps prevent large files or unbounded difference searches from overwhelming
/// background processes. If a wider range of settings is required, the caller must explicitly
/// adjust these parameters and bear the corresponding costs.
pub const DEFAULT_DIFF_BUDGET: DiffBudget = DiffBudget {
    max_input_bytes_per_side: 64 * 1024 * 1024,
    max_input_lines_per_side: 500_000,
    max_work: 2_000_000,
    max_edit_distance: 1024,
    max_blocks: 20_000,
    max_inline_tokens_per_block: 16_384,
    max_summary_items: 1,
    max_summary_excerpt_bytes: 160,
};

/// Myers sets a hard upper limit on the amount of memory that can be allocated for differential searches. This ensures that even if the caller increases the budget, there will still be no unlimited amount of memory allocated for such searches.
const MAX_TRACE_EDIT_DISTANCE: usize = 2048;

/// Difference calculation budget. All fields use deterministic counts instead of wall clock time, which facilitates testing and verification of cancel/degrade boundaries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiffBudget {
    /// The maximum number of UTF-8 bytes for single-sided input; if the limit is exceeded, it will directly degrade without copying or splitting lines.
    pub max_input_bytes_per_side: usize,
    /// Maximum number of rows on one side; if the limit is exceeded, the system will automatically degrade to prevent the row range array from growing indefinitely.
    pub max_input_lines_per_side: usize,
    /// The total amount of work allocated for handling differences between lines of code/characters is calculated based on the number of comparisons and retracesments performed.
    pub max_work: u64,
    /// The maximum edit distance allowed for single sequence differences; if exceeded, it will be degraded to a read-only summary.
    pub max_edit_distance: usize,
    /// The maximum number of difference blocks that can be retained for the complete result.
    pub max_blocks: usize,
    /// The maximum number of tokens containing two sets of words/chinese characters that can be modified within a single block.
    pub max_inline_tokens_per_block: usize,
    /// The maximum number of excerpts that can be attached to a degrade summary (currently, only the first difference location is considered).
    pub max_summary_items: usize,
    /// The degrade summary indicates the maximum number of bytes that can be extracted from each excerpt in a single text.
    pub max_summary_excerpt_bytes: usize,
}

impl Default for DiffBudget {
    /// Use the conservative default values to preserve the remaining security boundaries when the caller only wants to overwrite certain test fields.
    fn default() -> Self {
        DEFAULT_DIFF_BUDGET
    }
}

/// Collaborative cancel probe. In the production environment, use [`DiffCancellation`]. In testing, a fixed number of checks can be injected.
pub trait CancellationCheck: Send + Sync {
    /// When returning true, the calculation must be abandoned immediately and a cancel error must be returned. Partial or degraded results cannot be returned.
    fn is_cancelled(&self) -> bool;
}

/// The atomic elements that can be cloned are marked for cancellation, allowing them to be shared between backend tasks and the UI interface.
#[derive(Clone, Debug, Default)]
pub struct DiffCancellation {
    cancelled: Arc<AtomicBool>,
}

impl DiffCancellation {
    /// Create a marker that cannot be canceled. This ensures that each independent state is created separately, preventing tasks from canceling each other out.
    pub fn new() -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Mark cancel; all subsequent computations sharing the same mark will be aborted at the next checkpoint.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    /// Read the cancel status; uses the same atomic value as [`CancellationCheck`].
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

impl CancellationCheck for DiffCancellation {
    /// Entrust it to the atomic state, allowing the structure to be used directly as a cancel probe for calculations.
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

/// A snapshot of immutable text on one side, along with the revisions or file identities of the shared documents corresponding to that snapshot.
///
/// `text` uses `Arc<str>` to avoid recopying the entire text due to differences in results; the
/// text range is interpreted according to the UTF-8 byte offset of this snapshot. The shared
/// document text must be structured in [`DiffSnapshot::shared`] format. External disks or restored
/// texts must include at least the file identity observed during reading, for review during the
/// merge confirmation phase.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffSnapshot {
    pub text: Arc<str>,
    pub document_id: Option<DocumentId>,
    pub revision: Option<DocumentRevision>,
    pub identity: Option<FileIdentity>,
}

/// Standardize the input of differences into LF text: Only remove the first UTF-8 BOM, and normalize CRLF/CR line breaks to LF.
///
/// The text of shared documents is always maintained in LF format without BOM characters. The
/// original BOM/line endings are restored from the source snapshot when persisted to disk.
/// Therefore, the host must call this function before creating disk or external snapshots, to avoid
/// misjudging the original byte format as a complete difference between versions. It also prevents
/// the writing of `\r` or BOM characters during the merging and editing of shared documents.
#[must_use]
pub fn normalize_diff_text(text: &str) -> Cow<'_, str> {
    let without_bom = text.strip_prefix('\u{feff}').unwrap_or(text);
    if !without_bom.contains('\r') {
        return Cow::Borrowed(without_bom);
    }
    let mut normalized = String::with_capacity(without_bom.len());
    let mut chars = without_bom.chars().peekable();
    while let Some(character) = chars.next() {
        if character == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            normalized.push('\n');
        } else {
            normalized.push(character);
        }
    }
    Cow::Owned(normalized)
}

impl DiffSnapshot {
    /// Create a snapshot of the plain text; comparisons between two files or restored contents can be supplemented later with information about the files.
    pub fn plain(text: impl Into<Arc<str>>) -> Self {
        Self {
            text: text.into(),
            document_id: None,
            revision: None,
            identity: None,
        }
    }

    /// Create a local snapshot of the shared document identity; the merged transaction must be able to trace back to a unique document and revision.
    pub fn shared(
        document_id: DocumentId,
        revision: DocumentRevision,
        identity: FileIdentity,
        text: impl Into<Arc<str>>,
    ) -> Self {
        Self {
            text: text.into(),
            document_id: Some(document_id),
            revision: Some(revision),
            identity: Some(identity),
        }
    }

    /// The identity captured during the additional reading of external files. No changes are made to the main text or other metadata.
    pub fn with_identity(mut self, identity: FileIdentity) -> Self {
        self.identity = Some(identity);
        self
    }

    /// Additional external text revisions are provided for those calls where it's necessary to compare the changes made on both sides.
    pub fn with_revision(mut self, revision: DocumentRevision) -> Self {
        self.revision = Some(revision);
        self
    }
}

/// Error in difference calculation; cancellations within the invalid internal range must be explicitly returned, and degrades cannot be used to represent success.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffError {
    Cancelled,
    InvalidRange,
}

impl fmt::Display for DiffError {
    /// It provides stable Chinese error messages. Users can directly record or receive notifications based on these messages, without relying on any internal debugging formats.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => formatter.write_str("差异计算已取消"),
            Self::InvalidRange => formatter.write_str("差异范围不是有效的 UTF-8 源范围"),
        }
    }
}

/// Reason for degradation. After any resource boundary is triggered, a bounded summary and read-only access are returned, rather than partial merge results.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffDegradeReason {
    InputTooLarge,
    TooManyInputLines,
    WorkBudgetExceeded,
    EditDistanceExceeded,
    InlineTokensExceeded,
    TooManyBlocks,
}

impl fmt::Display for DiffDegradeReason {
    /// Provide a clear explanation of the degradation reasons in a way that is understandable to users, so that the interface can explain the sources of restrictions during the read-only state.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InputTooLarge => formatter.write_str("输入文本超过字节预算"),
            Self::TooManyInputLines => formatter.write_str("输入文本超过行数预算"),
            Self::WorkBudgetExceeded => formatter.write_str("差异计算超过工作量预算"),
            Self::EditDistanceExceeded => formatter.write_str("差异编辑距离超过预算"),
            Self::InlineTokensExceeded => formatter.write_str("行内词级差异超过 token 预算"),
            Self::TooManyBlocks => formatter.write_str("差异块数量超过预算"),
        }
    }
}

/// Summary of differences. During degradation, `change_blocks` becomes `None`, and the main text is not considered to be a complete representation of the differences.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffSummary {
    pub old_bytes: u64,
    pub new_bytes: u64,
    pub old_lines: u64,
    pub new_lines: u64,
    pub equal_prefix_bytes: u64,
    pub equal_suffix_bytes: u64,
    pub change_blocks: Option<usize>,
}

/// Retain the bounded context preserved in the degraded read-only summary; text truncation always occurs at UTF-8 character boundaries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffExcerpt {
    pub old_line: u64,
    pub new_line: u64,
    pub old_text: String,
    pub new_text: String,
    pub old_truncated: bool,
    pub new_truncated: bool,
}

/// Difference block types: deletion, pure insertion, or replacement of both sides of the rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffBlockKind {
    Deleted,
    Inserted,
    Modified,
}

/// Inline character/Chinese character difference segment type; `Replace` can simultaneously highlight the areas on both sides for better parallel highlighting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InlineSpanKind {
    Equal,
    Delete,
    Insert,
    Replace,
}

/// Inline differences within a block; the segments overwrite each other in sequence across the entire block, with empty areas represented by empty ranges.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineSpan {
    pub kind: InlineSpanKind,
    pub old_range: Range<u64>,
    pub new_range: Range<u64>,
}

/// A continuous block of non-equivalent rows; the ranges are within the UTF-8 byte ranges of the corresponding snapshots, while retaining the original row endings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffBlock {
    pub index: usize,
    pub kind: DiffBlockKind,
    pub old_range: Range<u64>,
    pub new_range: Range<u64>,
    pub old_lines: Range<usize>,
    pub new_lines: Range<usize>,
    pub inline: Vec<InlineSpan>,
}

/// The complete difference result includes two immutable snapshots used when binding the generation range. The replication only clones the Arc pointers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffResult {
    blocks: Vec<DiffBlock>,
    summary: DiffSummary,
    old_snapshot: DiffSnapshot,
    new_snapshot: DiffSnapshot,
}

impl DiffResult {
    /// Returns the difference blocks in order of their source arrangement. These blocks can be used for interface navigation and selecting which content to keep.
    pub fn blocks(&self) -> &[DiffBlock] {
        &self.blocks
    }

    /// Returns a statistical summary of the complete differences between the two versions.
    pub fn summary(&self) -> &DiffSummary {
        &self.summary
    }

    /// Returns the local baseline snapshot bound to the generation range. Merged transactions can only reference the coordinates of this snapshot.
    pub fn old_snapshot(&self) -> &DiffSnapshot {
        &self.old_snapshot
    }

    /// The external/disk snapshot bound to the generated range is returned.
    pub fn new_snapshot(&self) -> &DiffSnapshot {
        &self.new_snapshot
    }

    /// No difference between the two snapshots means that each byte of the two snapshots is identical.
    pub fn is_identical(&self) -> bool {
        self.blocks.is_empty()
    }

    /// Navigate to the next differential block starting from the current key block; `None` indicates that there is no subsequent block, so an implicit backtrack is not performed.
    pub fn next_change(&self, current: Option<usize>) -> Option<usize> {
        let len = self.blocks.len();
        match current {
            None => (len > 0).then_some(0),
            Some(index) => index.checked_add(1).filter(|next| *next < len),
        }
    }

    /// Navigate from the current index to the previous index with differences; `None` indicates no previous index available, so an implicit backtrack is not performed.
    pub fn previous_change(&self, current: Option<usize>) -> Option<usize> {
        let len = self.blocks.len();
        if len == 0 {
            return None;
        }
        match current {
            None => Some(len - 1),
            Some(0) => None,
            Some(index) => {
                let candidate = index.saturating_sub(1);
                (candidate < len).then_some(candidate)
            }
        }
    }
}

/// Snapshot degrade results: Only bounded summaries, the first difference extract, and the original snapshot can be viewed in read-only mode. Merging is prohibited.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DegradedDiff {
    reason: DiffDegradeReason,
    summary: DiffSummary,
    excerpts: Vec<DiffExcerpt>,
    old_snapshot: DiffSnapshot,
    new_snapshot: DiffSnapshot,
}

impl DegradedDiff {
    /// Return the deterministic reason that triggered the degradation.
    pub fn reason(&self) -> DiffDegradeReason {
        self.reason
    }

    /// Return a bounded statistical summary; `change_blocks` is always equal to `None`. The caller should not use this information to construct transactions.
    pub fn summary(&self) -> &DiffSummary {
        &self.summary
    }

    /// Returning an excerpt from the context that is constrained by `max_summary_items` and `max_summary_excerpt_bytes`.
    pub fn excerpts(&self) -> &[DiffExcerpt] {
        &self.excerpts
    }

    /// Returns the local snapshot reference used for read-only viewing.
    pub fn old_snapshot(&self) -> &DiffSnapshot {
        &self.old_snapshot
    }

    /// Returns the external snapshot reference used for read-only viewing.
    pub fn new_snapshot(&self) -> &DiffSnapshot {
        &self.new_snapshot
    }
}

/// The output of the difference calculation; the degrade branch does not expose the difference blocks and transaction entries, ensuring read-only in terms of type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffOutcome {
    Complete(DiffResult),
    Degraded(DegradedDiff),
}

impl DiffOutcome {
    /// Return the complete results. In the case of a degrade result, return `None` to prevent the caller from misusing some of the differences.
    pub fn complete(&self) -> Option<&DiffResult> {
        match self {
            Self::Complete(result) => Some(result),
            Self::Degraded(_) => None,
        }
    }

    /// The degrade result is returned. The complete result is `None`.
    pub fn degraded(&self) -> Option<&DegradedDiff> {
        match self {
            Self::Complete(_) => None,
            Self::Degraded(degraded) => Some(degraded),
        }
    }

    /// Determine whether it is in a read-only degrade state; the interface will then close the block selection and merge confirmation entries accordingly.
    pub fn is_readonly(&self) -> bool {
        matches!(self, Self::Degraded(_))
    }

    /// Return the local snapshot bound to this calculation. It can be read-only, whether it is complete or degraded.
    pub fn old_snapshot(&self) -> &DiffSnapshot {
        match self {
            Self::Complete(result) => result.old_snapshot(),
            Self::Degraded(degraded) => degraded.old_snapshot(),
        }
    }

    /// Return the external snapshot bound to this calculation. It can be read-only, whether it is complete or degraded.
    pub fn new_snapshot(&self) -> &DiffSnapshot {
        match self {
            Self::Complete(result) => result.new_snapshot(),
            Self::Degraded(degraded) => degraded.new_snapshot(),
        }
    }

    /// Return a statistical summary of the complete or degraded results.
    pub fn summary(&self) -> &DiffSummary {
        match self {
            Self::Complete(result) => result.summary(),
            Self::Degraded(degraded) => degraded.summary(),
        }
    }
}

/// Internal cancellation reasons; cancel and degrade are handled separately to ensure that cancellation is never disguised as something that can be viewed in a summary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Abort {
    Cancelled,
    Degraded(DiffDegradeReason),
    InvalidRange,
}

/// Deterministic workload and cancel checker; all loops are checked for cancellation before consuming the budget, to avoid delays or late return results.
struct Progress<'a> {
    remaining_work: u64,
    cancellation: &'a dyn CancellationCheck,
}

impl<'a> Progress<'a> {
    /// Bind the budget and cancel the probe; the caller must first complete a top-level cancel check.
    fn new(max_work: u64, cancellation: &'a dyn CancellationCheck) -> Self {
        Self {
            remaining_work: max_work,
            cancellation,
        }
    }

    /// Consume workload and check for cancellations; exceed the budget, resulting in a unified read-only degradation without any partial differences being truncated.
    fn tick(&mut self, amount: u64) -> Result<(), Abort> {
        if self.cancellation.is_cancelled() {
            return Err(Abort::Cancelled);
        }
        if amount > self.remaining_work {
            return Err(Abort::Degraded(DiffDegradeReason::WorkBudgetExceeded));
        }
        self.remaining_work -= amount;
        Ok(())
    }
}

/// Internal row entries are saved both in range and sliced text format; during construction, the boundary is validated by `str::get`, and subsequent comparisons do not involve slicing.
struct LineEntry<'a> {
    range: Range<usize>,
    text: &'a str,
}

/// The inline token entries also retain the validated range and text, to avoid generalization failures during comparison stages.
struct TokenEntry<'a> {
    range: Range<usize>,
    text: &'a str,
}

/// Sequence difference results; the number of reusable equal elements for prefix/suffix, with ops only covering the middle part and the index being restored to the original sequence.
struct SequenceDiff {
    prefix: usize,
    suffix: usize,
    ops: Vec<EditStep>,
}

/// The sequence editing process utilizes continuous range compression to reduce large segments of text, thereby avoiding the memory overhead associated with enumerating repeated lines in lengthy documents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditStep {
    Equal { old: usize, new: usize, len: usize },
    Delete { old: usize, len: usize },
    Insert { new: usize, len: usize },
}

/// Calculate the difference between two immutable snapshots. Canceling will result in an error;
/// exceeding the budget will cause a read-only degrade summary to be returned. Only with complete
/// results can you proceed to merge preview and single transaction construction.
pub fn compute_diff(
    old: &DiffSnapshot,
    new: &DiffSnapshot,
    budget: &DiffBudget,
    cancellation: &dyn CancellationCheck,
) -> Result<DiffOutcome, DiffError> {
    if cancellation.is_cancelled() {
        return Err(DiffError::Cancelled);
    }
    match compute_complete(old, new, budget, cancellation) {
        Ok(result) => Ok(DiffOutcome::Complete(result)),
        Err(Abort::Cancelled) => Err(DiffError::Cancelled),
        Err(Abort::InvalidRange) => Err(DiffError::InvalidRange),
        Err(Abort::Degraded(reason)) => {
            build_degraded(old, new, reason, budget, cancellation).map(DiffOutcome::Degraded)
        }
    }
}

/// Complete difference processing steps: First, check the input size. Then, identify the rows that need to be retained at the end of the dataset. Finally, calculate the differences between individual rows and between words/characters within each block.
fn compute_complete(
    old: &DiffSnapshot,
    new: &DiffSnapshot,
    budget: &DiffBudget,
    cancellation: &dyn CancellationCheck,
) -> Result<DiffResult, Abort> {
    let mut progress = Progress::new(budget.max_work, cancellation);
    progress.tick(0)?;
    if old.text.len() > budget.max_input_bytes_per_side
        || new.text.len() > budget.max_input_bytes_per_side
    {
        return Err(Abort::Degraded(DiffDegradeReason::InputTooLarge));
    }
    let old_lines = split_lines(&old.text, budget.max_input_lines_per_side, &mut progress)?;
    let new_lines = split_lines(&new.text, budget.max_input_lines_per_side, &mut progress)?;
    let line_diff = diff_sequences(
        old_lines.len(),
        new_lines.len(),
        budget.max_edit_distance,
        &mut progress,
        |old_index, new_index| {
            old_lines
                .get(old_index)
                .zip(new_lines.get(new_index))
                .is_some_and(|(old_line, new_line)| old_line.text == new_line.text)
        },
    )?;
    let blocks = build_blocks(
        old,
        new,
        &old_lines,
        &new_lines,
        &line_diff,
        budget,
        &mut progress,
    )?;
    let (equal_prefix_bytes, equal_suffix_bytes) =
        equal_prefix_suffix_bytes(&old.text, &new.text, cancellation).map_err(map_diff_error)?;
    let summary = DiffSummary {
        old_bytes: to_u64(old.text.len())?,
        new_bytes: to_u64(new.text.len())?,
        old_lines: to_u64(old_lines.len())?,
        new_lines: to_u64(new_lines.len())?,
        equal_prefix_bytes,
        equal_suffix_bytes,
        change_blocks: Some(blocks.len()),
    };
    Ok(DiffResult {
        blocks,
        summary,
        old_snapshot: old.clone(),
        new_snapshot: new.clone(),
    })
}

/// Separate lines using CR, LF, and CRLF, and retain the original terminators of each line. Do not create additional blank lines at the end of the text; empty text will appear as zero lines.
fn split_lines<'a>(
    text: &'a str,
    max_lines: usize,
    progress: &mut Progress<'_>,
) -> Result<Vec<LineEntry<'a>>, Abort> {
    let bytes = text.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte != b'\r' && byte != b'\n' {
            index += 1;
            continue;
        }
        if byte == b'\r' && bytes.get(index + 1) == Some(&b'\n') {
            index += 2;
        } else {
            index += 1;
        }
        progress.tick(1)?;
        if lines.len() >= max_lines {
            return Err(Abort::Degraded(DiffDegradeReason::TooManyInputLines));
        }
        let slice = text.get(start..index).ok_or(Abort::InvalidRange)?;
        lines.push(LineEntry {
            range: start..index,
            text: slice,
        });
        start = index;
    }
    if start < bytes.len() {
        progress.tick(1)?;
        if lines.len() >= max_lines {
            return Err(Abort::Degraded(DiffDegradeReason::TooManyInputLines));
        }
        let slice = text.get(start..bytes.len()).ok_or(Abort::InvalidRange)?;
        lines.push(LineEntry {
            range: start..bytes.len(),
            text: slice,
        });
    }
    Ok(lines)
}

/// Count the number of rows without allocating row arrays for use in degrade summaries; the rules remain consistent with `split_lines`.
fn count_lines_cancellable(
    text: &str,
    cancellation: &dyn CancellationCheck,
) -> Result<u64, DiffError> {
    let bytes = text.as_bytes();
    let mut lines = 0u64;
    let mut start = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        if index.is_multiple_of(4096) && cancellation.is_cancelled() {
            return Err(DiffError::Cancelled);
        }
        let byte = bytes[index];
        if byte == b'\r' {
            index += usize::from(bytes.get(index + 1) == Some(&b'\n'));
            index += 1;
            lines = lines.saturating_add(1);
            start = index;
        } else if byte == b'\n' {
            index += 1;
            lines = lines.saturating_add(1);
            start = index;
        } else {
            index += 1;
        }
    }
    if start < bytes.len() {
        lines = lines.saturating_add(1);
    }
    Ok(lines)
}

/// Calculate the non-overlapping byte-level common prefixes and suffixes; used only for summaries, not involved in any source code reconstruction authorization.
fn equal_prefix_suffix_bytes(
    old: &str,
    new: &str,
    cancellation: &dyn CancellationCheck,
) -> Result<(u64, u64), DiffError> {
    let old_bytes = old.as_bytes();
    let new_bytes = new.as_bytes();
    let min_len = old_bytes.len().min(new_bytes.len());
    let mut prefix = 0usize;
    while prefix < min_len {
        if prefix.is_multiple_of(4096) && cancellation.is_cancelled() {
            return Err(DiffError::Cancelled);
        }
        if old_bytes[prefix] != new_bytes[prefix] {
            break;
        }
        prefix += 1;
    }
    let max_suffix = min_len - prefix;
    let mut suffix = 0usize;
    while suffix < max_suffix {
        if suffix.is_multiple_of(4096) && cancellation.is_cancelled() {
            return Err(DiffError::Cancelled);
        }
        let old_index = old_bytes.len() - 1 - suffix;
        let new_index = new_bytes.len() - 1 - suffix;
        if old_bytes[old_index] != new_bytes[new_index] {
            break;
        }
        suffix += 1;
    }
    Ok((usize_to_u64_diff(prefix)?, usize_to_u64_diff(suffix)?))
}

mod sequence;
use sequence::*;
mod inline;
pub use inline::*;
#[cfg(test)]
#[path = "../../tests/unit/document_diff.rs"]
mod tests;

mod merge;
pub use merge::*;

impl std::error::Error for DiffError {}

impl std::error::Error for MergeError {}
