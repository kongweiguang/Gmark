// @author kongweiguang

//! Pure state machine for the standalone external-conflict Diff tab: frozen target and baseline,
//! undoable draft, per-block actions, manual-edit range protection, staleness/re-comparison, and
//! save state transitions.
//!
//! This module does not depend on GPUI, the filesystem, or `DocumentController`; all disk reads/writes
//! and protected writes go through `ConflictDiffPort` (see `tab_save.rs`), so pure state transitions can
//! be fully regression-tested without the UI and the Diff tab is never mistaken for a shared-document view.
//! The comparison follows the existing convention: `capture.old` is the local edit at capture time and
//! `capture.new` is the disk version; the UI shows disk in the left column and current/result in the right.

#[cfg(test)]
#[path = "../../tests/unit/document_diff_tab.rs"]
mod tests;

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gmark_document_core::DocumentRevision;
use gmark_document_runtime::{DocumentId, FileIdentity, ThreeWayMergeOutcome, merge_three_way};
use gmark_plugin_sdk::PaneItemId;
use uuid::Uuid;

use super::review::DiffScenario;
use super::tab_save::{ConflictSaveError, ConflictSaveOutcome, ConflictSaveRequest};
use super::{BlockChoice, DiffBlockKind, DiffCapture, DiffOutcome, DiffResult, MergeTarget};

/// When the actual pane content width drops below this threshold, switch to single-column inline insertions/deletions (same criterion as the old diff popup).
pub const CONFLICT_DIFF_INLINE_BREAKPOINT_PX: f32 = 760.0;
/// Salt mapping a `DocumentId` to a stable `PaneItemId` within a window, so repeated opens only focus the same tab.
const CONFLICT_DIFF_ITEM_SALT: u128 = 0x676d_6172_6b5f_636f_6e66_6c69_6374_6162;
/// Per-tab draft undo-stack cap, avoiding unbounded history of the entire text during long typing sessions; the oldest step is dropped beyond the cap.
const MAX_DRAFT_HISTORY: usize = 256;

/// Determines whether the actual pane width requires the inline layout; tests and the view share the same threshold so window width never substitutes for pane width.
#[must_use]
pub fn conflict_diff_uses_inline_layout(pane_width_px: f32) -> bool {
    pane_width_px > 0.0 && pane_width_px < CONFLICT_DIFF_INLINE_BREAKPOINT_PX
}

/// Derives a stable Diff tab `PaneItemId` from the original document identity: reopening the same document in
/// the same window only focuses the existing tab, while different documents or windows stay independent; the ID
/// neither enters session restore nor is associated with shared-document leases.
#[must_use]
pub fn conflict_diff_item_id(document_id: DocumentId) -> PaneItemId {
    let raw = document_id.uuid().as_u128() ^ CONFLICT_DIFF_ITEM_SALT;
    PaneItemId::from_uuid(Uuid::from_u128(raw))
}

/// Frozen request to open a standalone Diff tab; records only the original document identity and path, unaffected by current focus or later switches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictDiffRequest {
    pub document_id: DocumentId,
    pub target_path: PathBuf,
    /// The original document view that initiated the conflict entry, kept only as a diagnostic anchor; write targets are always bound by `document_id`.
    pub source_item_id: Option<PaneItemId>,
}

impl ConflictDiffRequest {
    /// Builds the frozen request from the original document and path; the path is only used for the title and port capture, never for locating a focused tab.
    #[must_use]
    pub fn new(document_id: DocumentId, target_path: impl Into<PathBuf>) -> Self {
        Self {
            document_id,
            target_path: target_path.into(),
            source_item_id: None,
        }
    }

    /// Attaches the initiating entry's view identity, stored purely as diagnostic information and not involved in write-target resolution.
    #[must_use]
    pub fn with_source_item(mut self, item_id: PaneItemId) -> Self {
        self.source_item_id = Some(item_id);
        self
    }

    /// Returns a title fragment containing only the file name, avoiding exposing long paths in the UI.
    #[must_use]
    pub fn file_name(&self) -> String {
        self.target_path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_default()
    }
}

/// A successfully captured and validated external-conflict comparison; keeps the full snapshots and the single write-to-disk binding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictDiffComparison {
    capture: DiffCapture,
    outcome: DiffOutcome,
    target: MergeTarget,
    local_identity: FileIdentity,
}

impl ConflictDiffComparison {
    /// A writable comparison may only be created after validating the host capture binding: it must bind the same
    /// document, baseline revision, local identity, and disk identity, preventing the UI or late tasks from writing
    /// the external conflict onto another document or a stale disk snapshot.
    pub fn new(capture: DiffCapture, outcome: DiffOutcome) -> Result<Self, String> {
        if capture.scenario != DiffScenario::ExternalConflict {
            return Err("独立 Diff 标签只接受外部冲突比较".to_owned());
        }
        let target = capture
            .target
            .clone()
            .ok_or_else(|| "外部冲突比较缺少目标绑定".to_owned())?;
        let document_id = capture
            .document_id
            .ok_or_else(|| "外部冲突比较缺少文档身份".to_owned())?;
        if document_id != target.document_id {
            return Err("外部冲突比较的文档身份与目标绑定不一致".to_owned());
        }
        if capture.old.document_id != Some(document_id) {
            return Err("本地快照未绑定到目标文档".to_owned());
        }
        if capture.old.revision != Some(target.base_revision) {
            return Err("本地快照修订与目标基线不一致".to_owned());
        }
        if capture.new.identity.as_ref() != Some(&target.disk_identity) {
            return Err("磁盘快照身份与目标绑定不一致".to_owned());
        }
        let local_identity = capture
            .old
            .identity
            .clone()
            .ok_or_else(|| "本地快照缺少文件身份".to_owned())?;
        if target.target_path.as_os_str().is_empty() {
            return Err("外部冲突目标路径为空".to_owned());
        }
        Ok(Self {
            capture,
            outcome,
            target,
            local_identity,
        })
    }

    #[must_use]
    pub fn outcome(&self) -> &DiffOutcome {
        &self.outcome
    }

    #[must_use]
    pub fn target(&self) -> &MergeTarget {
        &self.target
    }

    #[must_use]
    pub fn local_identity(&self) -> &FileIdentity {
        &self.local_identity
    }

    #[must_use]
    pub fn result(&self) -> Option<&DiffResult> {
        self.outcome.complete()
    }

    #[must_use]
    pub fn is_readonly(&self) -> bool {
        self.outcome.is_readonly()
    }

    #[must_use]
    pub fn disk_text(&self) -> &str {
        self.capture.new.text.as_ref()
    }

    #[must_use]
    pub fn local_text(&self) -> &str {
        self.capture.old.text.as_ref()
    }
}

/// Draft mapping and protection state of a single diff block in the standalone Diff tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictDiffBlockState {
    pub index: usize,
    pub kind: DiffBlockKind,
    pub old_range: Range<u64>,
    pub new_range: Range<u64>,
    pub old_lines: Range<usize>,
    pub new_lines: Range<usize>,
    /// Block text in the local snapshot ("keep current").
    pub old_text: String,
    /// Block text in the disk snapshot ("take disk").
    pub disk_text: String,
    /// The block's current byte range in the draft; `None` when re-comparison finds the draft no longer matches the new local snapshot.
    pub draft_range: Option<Range<usize>>,
    /// The most recent automatic choice still aligned; `None` after manual edits or once detached from the baseline.
    pub choice: Option<BlockChoice>,
    /// Set once a manual edit overlaps the block range; per-block actions must stay disabled so they cannot overwrite manual edits.
    pub manually_edited: bool,
}

impl ConflictDiffBlockState {
    /// Automatic per-block actions are only allowed while the block still has a reliable draft range and has not been touched by manual edits.
    #[must_use]
    pub const fn action_enabled(&self) -> bool {
        self.draft_range.is_some() && !self.manually_edited
    }
}

/// The range in the new text after one draft edit, letting the view place the caret at a safe position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictDiffEditResult {
    pub range: Range<usize>,
}

/// Reason a per-block action was rejected; the UI uses it to preserve manual edits and hint at next steps when needed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConflictDiffDraftError {
    /// The draft buffer range is invalid (defensive rejection — unknown text is never overwritten).
    InvalidRange,
    /// The requested block index does not exist.
    BlockOutOfRange,
    /// After re-comparison the draft has been manually edited, so old block coordinates are no longer trustworthy and automatic actions stay disabled.
    BlockDetached,
    /// The block overlaps a manual-edit range, so automatic actions are disabled.
    BlockManuallyEdited,
    /// The current comparison is still a read-only degradation and cannot produce a draft or block actions.
    ComparisonReadOnly,
    /// The comparison is not ready yet or has been replaced by a load failure.
    NotReady,
    /// Re-comparison is in progress; wait for the new baseline to install rather than writing old coordinates into the new binding.
    CapturePending,
    /// The comparison is stale (the original document or disk changed again); re-compare before operating.
    StaleComparison,
    /// A save is in progress; draft and binding are frozen.
    SaveInProgress,
    /// The save already succeeded; further edits/saves wait for the tab to close.
    AlreadySaved,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DraftBlockFlags {
    choice: Option<BlockChoice>,
    manually_edited: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BlockStateChange {
    index: usize,
    before: DraftBlockFlags,
    after: DraftBlockFlags,
    before_range: Range<usize>,
    after_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DraftHistoryEntry {
    /// The replacement range in the pre-edit text; undo/redo apply the forward or reverse edit based on it.
    range: Range<usize>,
    removed: String,
    inserted: String,
    /// Records the state and ranges of all blocks touched by this edit so undo/redo restore them exactly;
    /// untouched blocks are still symmetrically restored by `apply_plain_edit`'s shifting, keeping ranges
    /// reversible even after cross-block deletions/insertions.
    changes: Vec<BlockStateChange>,
}

/// The tab-owned undoable draft: text, diff-block mapping, and history are never written into the original document or Controller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictDraft {
    text: String,
    initial_text: String,
    blocks: Vec<ConflictDiffBlockState>,
    undo: Vec<DraftHistoryEntry>,
    redo: Vec<DraftHistoryEntry>,
}

impl ConflictDraft {
    /// Generates the initial draft from a complete comparison: the draft equals the current local edit and every
    /// block defaults to "keep current", so opening a comparison without operating never changes the original semantics.
    pub(crate) fn fresh(comparison: &ConflictDiffComparison) -> Result<Option<Self>, String> {
        let Some(result) = comparison.result() else {
            return Ok(None);
        };
        let local_text = comparison.local_text();
        let disk_text = comparison.disk_text();
        let mut blocks = Vec::with_capacity(result.blocks().len());
        for block in result.blocks() {
            let old_piece = snapshot_piece(local_text, &block.old_range)?;
            let disk_piece = snapshot_piece(disk_text, &block.new_range)?;
            let old_start = usize::try_from(block.old_range.start)
                .map_err(|_| "旧块起点超出 usize".to_owned())?;
            let old_end = usize::try_from(block.old_range.end)
                .map_err(|_| "旧块终点超出 usize".to_owned())?;
            blocks.push(ConflictDiffBlockState {
                index: block.index,
                kind: block.kind,
                old_range: block.old_range.clone(),
                new_range: block.new_range.clone(),
                old_lines: block.old_lines.clone(),
                new_lines: block.new_lines.clone(),
                old_text: old_piece.to_owned(),
                disk_text: disk_piece.to_owned(),
                draft_range: Some(old_start..old_end),
                choice: Some(BlockChoice::KeepLocal),
                manually_edited: false,
            });
        }
        Ok(Some(Self {
            text: local_text.to_owned(),
            initial_text: local_text.to_owned(),
            blocks,
            undo: Vec::new(),
            redo: Vec::new(),
        }))
    }

    /// Preserves the user draft across re-comparison: the text is kept verbatim but block actions are marked
    /// disabled (ranges cleared), because the new comparison's block coordinates are based on the new local
    /// snapshot and must not overwrite a possibly hand-edited draft.
    pub(crate) fn preserved(
        comparison: &ConflictDiffComparison,
        preserved_text: String,
    ) -> Result<Self, String> {
        let fresh =
            Self::fresh(comparison)?.ok_or_else(|| "只读比较不能生成可编辑保留草稿".to_owned())?;
        let mut blocks = fresh.blocks;
        for block in &mut blocks {
            block.draft_range = None;
            block.choice = None;
            block.manually_edited = true;
        }
        Ok(Self {
            text: preserved_text,
            initial_text: fresh.initial_text,
            blocks,
            undo: Vec::new(),
            redo: Vec::new(),
        })
    }

    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    #[must_use]
    pub fn blocks(&self) -> &[ConflictDiffBlockState] {
        &self.blocks
    }

    /// The draft is considered unsaved once its text diverges from the local snapshot of this capture; undoing back to the original restores the clean state automatically.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.text != self.initial_text
    }

    /// Accepts the new full text from the native edit control, derives the minimal replacement range, and runs the
    /// unified edit pipeline so direct typing, paste, IME commits, and deletions all precisely update block ranges
    /// and manual-edit protection.
    pub(crate) fn apply_user_text(&mut self, new_text: &str) -> Option<ConflictDiffEditResult> {
        if new_text == self.text {
            return None;
        }
        let (range, replacement) = minimal_text_edit(&self.text, new_text);
        self.apply_edit_internal(range, &replacement, None).ok()
    }

    /// Applies one user edit at an explicit range; out-of-bounds or non-character-boundary input is rejected outright, avoiding corrupting the draft's UTF-8.
    pub(crate) fn apply_user_edit(
        &mut self,
        range: Range<usize>,
        replacement: &str,
    ) -> Option<ConflictDiffEditResult> {
        if !valid_text_range(&self.text, &range) {
            return None;
        }
        if self.text.get(range.clone()) == Some(replacement) {
            return None;
        }
        self.apply_edit_internal(range, replacement, None).ok()
    }

    /// Executes a per-block action: replaces only that block's draft range; if the draft range content no longer
    /// matches the block state record (possibly altered by unknown edits), the overwrite is rejected and the block
    /// is marked manually edited, preventing "choosing another block" from silently erasing user text.
    pub(crate) fn apply_block_choice(
        &mut self,
        index: usize,
        choice: BlockChoice,
    ) -> Result<ConflictDiffEditResult, ConflictDiffDraftError> {
        let block = self
            .blocks
            .get(index)
            .cloned()
            .ok_or(ConflictDiffDraftError::BlockOutOfRange)?;
        let range = block
            .draft_range
            .clone()
            .ok_or(ConflictDiffDraftError::BlockDetached)?;
        if block.manually_edited {
            return Err(ConflictDiffDraftError::BlockManuallyEdited);
        }
        let slice = self
            .text
            .get(range.clone())
            .ok_or(ConflictDiffDraftError::InvalidRange)?;
        let expected = block.choice.unwrap_or(BlockChoice::KeepLocal);
        if !block_slice_matches(&block, expected, slice) {
            // Defensive degradation: when range content disagrees with the record, automatic actions are no longer trusted — keep the existing text and disable the block.
            if let Some(current) = self.blocks.get_mut(index) {
                current.choice = None;
                current.manually_edited = true;
            }
            return Err(ConflictDiffDraftError::BlockManuallyEdited);
        }
        let replacement = match choice {
            BlockChoice::KeepLocal => block.old_text.clone(),
            BlockChoice::KeepIncoming => block.disk_text.clone(),
            BlockChoice::KeepBoth => {
                let mut combined = String::with_capacity(
                    block.old_text.len().saturating_add(block.disk_text.len()),
                );
                combined.push_str(&block.old_text);
                combined.push_str(&block.disk_text);
                combined
            }
        };
        if block.choice == Some(choice) && slice == replacement {
            return Ok(ConflictDiffEditResult { range });
        }
        self.apply_edit_internal(range, &replacement, Some((index, choice)))
    }

    /// Undoes the most recent step; text ranges, block ranges, and block choice states are restored together, keeping automatic action availability consistent after undo.
    pub(crate) fn undo(&mut self) -> Option<ConflictDiffEditResult> {
        let entry = self.undo.pop()?;
        let range = entry.range.start..entry.range.start.saturating_add(entry.inserted.len());
        if !valid_text_range(&self.text, &range) {
            self.undo.push(entry);
            return None;
        }
        self.apply_plain_edit(&range, &entry.removed);
        for change in &entry.changes {
            if let Some(block) = self.blocks.get_mut(change.index) {
                block.choice = change.before.choice;
                block.manually_edited = change.before.manually_edited;
                block.draft_range = Some(change.before_range.clone());
            }
        }
        let result = ConflictDiffEditResult {
            range: range.start..range.start.saturating_add(entry.removed.len()),
        };
        self.redo.push(entry);
        Some(result)
    }

    /// Redoes the most recently undone edit, restoring ranges and block states in strict symmetry with undo.
    pub(crate) fn redo(&mut self) -> Option<ConflictDiffEditResult> {
        let entry = self.redo.pop()?;
        if !valid_text_range(&self.text, &entry.range) {
            self.redo.push(entry);
            return None;
        }
        self.apply_plain_edit(&entry.range, &entry.inserted);
        for change in &entry.changes {
            if let Some(block) = self.blocks.get_mut(change.index) {
                block.choice = change.after.choice;
                block.manually_edited = change.after.manually_edited;
                block.draft_range = Some(change.after_range.clone());
            }
        }
        let result = ConflictDiffEditResult {
            range: entry.range.start..entry.range.start.saturating_add(entry.inserted.len()),
        };
        self.undo.push(entry);
        Some(result)
    }

    /// Unified edit pipeline: record block state changes first, then replace the text and shift all block ranges,
    /// and finally write history. Any failure happens before the actual mutation, so a half-updated draft or block
    /// mapping is never left behind.
    fn apply_edit_internal(
        &mut self,
        range: Range<usize>,
        replacement: &str,
        action: Option<(usize, BlockChoice)>,
    ) -> Result<ConflictDiffEditResult, ConflictDiffDraftError> {
        if !valid_text_range(&self.text, &range) {
            return Err(ConflictDiffDraftError::InvalidRange);
        }
        let removed = self
            .text
            .get(range.clone())
            .ok_or(ConflictDiffDraftError::InvalidRange)?
            .to_owned();
        let mut changes = Vec::new();
        for (index, block) in self.blocks.iter().enumerate() {
            let Some(block_range) = block.draft_range.clone() else {
                continue;
            };
            let is_target = matches!(action, Some((target, _)) if target == index);
            if !is_target && !range_touches_block(&range, &block_range) {
                continue;
            }
            let before = DraftBlockFlags {
                choice: block.choice,
                manually_edited: block.manually_edited,
            };
            let after = if let Some((target, choice)) = action
                && target == index
            {
                DraftBlockFlags {
                    choice: Some(choice),
                    manually_edited: false,
                }
            } else {
                DraftBlockFlags {
                    choice: None,
                    manually_edited: true,
                }
            };
            let after_range = transform_block_range(&range, replacement.len(), &block_range, true);
            changes.push(BlockStateChange {
                index,
                before,
                after,
                before_range: block_range,
                after_range,
            });
        }
        if removed == replacement
            && changes.iter().all(|change| {
                change.before == change.after && change.before_range == change.after_range
            })
        {
            return Ok(ConflictDiffEditResult {
                range: range.start..range.start.saturating_add(replacement.len()),
            });
        }
        self.apply_plain_edit(&range, replacement);
        for change in &changes {
            if let Some(block) = self.blocks.get_mut(change.index) {
                block.choice = change.after.choice;
                block.manually_edited = change.after.manually_edited;
                block.draft_range = Some(change.after_range.clone());
            }
        }
        let result = ConflictDiffEditResult {
            range: range.start..range.start.saturating_add(replacement.len()),
        };
        if self.undo.len() >= MAX_DRAFT_HISTORY {
            self.undo.remove(0);
        }
        self.undo.push(DraftHistoryEntry {
            range,
            removed,
            inserted: replacement.to_owned(),
            changes,
        });
        self.redo.clear();
        Ok(result)
    }

    /// Only replaces the text and synchronously shifts all still-aligned block ranges; block choice/manual-edit
    /// flags are restored separately by the caller based on history or edit origin, so undo and redo share the same
    /// range-shifting logic symmetrically.
    fn apply_plain_edit(&mut self, range: &Range<usize>, replacement: &str) {
        self.text.replace_range(range.clone(), replacement);
        let inserted_len = replacement.len();
        for block in &mut self.blocks {
            if let Some(block_range) = block.draft_range.clone() {
                let touched = range_touches_block(range, &block_range);
                block.draft_range = Some(transform_block_range(
                    range,
                    inserted_len,
                    &block_range,
                    touched,
                ));
            }
        }
    }
}

/// Checks whether the comparison-phase automatic choice still matches the draft slice, preventing unknown changes from being overwritten by the next block action.
fn block_slice_matches(block: &ConflictDiffBlockState, choice: BlockChoice, slice: &str) -> bool {
    match choice {
        BlockChoice::KeepLocal => slice == block.old_text,
        BlockChoice::KeepIncoming => slice == block.disk_text,
        BlockChoice::KeepBoth => {
            slice.len() == block.old_text.len().saturating_add(block.disk_text.len())
                && slice.starts_with(&block.old_text)
                && slice
                    .get(block.old_text.len()..)
                    .is_some_and(|rest| rest == block.disk_text)
        }
    }
}

/// Slices a snapshot by a `u64` range validating UTF-8 boundaries; out-of-range input errors instead of truncating.
fn snapshot_piece<'a>(text: &'a str, range: &Range<u64>) -> Result<&'a str, String> {
    let start = usize::try_from(range.start).map_err(|_| "块范围起点溢出".to_owned())?;
    let end = usize::try_from(range.end).map_err(|_| "块范围终点溢出".to_owned())?;
    text.get(start..end)
        .ok_or_else(|| "块范围不是有效的 UTF-8 快照范围".to_owned())
}

/// Validates that an edit range lies on UTF-8 boundaries; any out-of-bounds, reversed, or mid-codepoint input is rejected from entering the draft.
fn valid_text_range(text: &str, range: &Range<usize>) -> bool {
    range.start <= range.end
        && range.end <= text.len()
        && text.is_char_boundary(range.start)
        && text.is_char_boundary(range.end)
}

/// Derives the minimal single replacement range between two text versions: native edit controls produce one
/// contiguous change, so reconstructing the replacement range from the common prefix/suffix suffices for block
/// range mapping; boundary back-off guarantees no cut inside a UTF-8 codepoint.
fn minimal_text_edit(old: &str, new: &str) -> (Range<usize>, String) {
    let old_bytes = old.as_bytes();
    let new_bytes = new.as_bytes();
    let max_prefix = old_bytes.len().min(new_bytes.len());
    let mut prefix = 0usize;
    while prefix < max_prefix && old_bytes[prefix] == new_bytes[prefix] {
        prefix += 1;
    }
    while prefix > 0 && (!old.is_char_boundary(prefix) || !new.is_char_boundary(prefix)) {
        prefix -= 1;
    }
    let max_suffix = old_bytes
        .len()
        .saturating_sub(prefix)
        .min(new_bytes.len().saturating_sub(prefix));
    let mut suffix = 0usize;
    while suffix < max_suffix
        && old_bytes[old_bytes.len() - 1 - suffix] == new_bytes[new_bytes.len() - 1 - suffix]
    {
        suffix += 1;
    }
    while suffix > 0
        && (!old.is_char_boundary(old.len() - suffix) || !new.is_char_boundary(new.len() - suffix))
    {
        suffix -= 1;
    }
    let old_range = prefix..old.len().saturating_sub(suffix);
    let replacement = new[prefix..new.len().saturating_sub(suffix)].to_owned();
    (old_range, replacement)
}

/// Determines whether an edit touches a block range: a non-empty edit inside the block overlaps directly; an
/// empty insertion only touches inside the block; an empty block is touched whenever the edit passes its single
/// point (conservatively preventing overwrites of hand-typed text inserted at an insertion block's position).
fn range_touches_block(edit: &Range<usize>, block: &Range<usize>) -> bool {
    if block.is_empty() {
        let point = block.start;
        if edit.is_empty() {
            edit.start == point
        } else {
            edit.start <= point && point <= edit.end
        }
    } else if edit.is_empty() {
        // Boundary insertions also count as touching the adjacent block: when typing with the caret at a block's
        // start/end, later automatic actions must not rewrite that block using stale coordinates; ordinary
        // inter-block context (outside every block range) still affects no other block.
        edit.start >= block.start && edit.start <= block.end
    } else {
        edit.start < block.end && edit.end > block.start
    }
}

/// Safely shifts by a signed offset of unknown magnitude; negative deltas never underflow into invalid ranges.
fn shift_signed(value: usize, delta: isize) -> usize {
    if delta >= 0 {
        value.saturating_add(delta as usize)
    } else {
        value.saturating_sub(delta.unsigned_abs())
    }
}

mod recompare;
pub use recompare::*;
