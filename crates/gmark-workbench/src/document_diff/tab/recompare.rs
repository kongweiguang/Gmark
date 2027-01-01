// @author kongweiguang

use super::*;

/// Maps a block's draft range across one edit: untouched blocks stay or shift; touched blocks map onto the new
/// text range by edge affinity, so a later undo can restore the original range through the symmetric inverse mapping.
pub(super) fn transform_block_range(
    edit: &Range<usize>,
    inserted_len: usize,
    block: &Range<usize>,
    touched: bool,
) -> Range<usize> {
    let delta = inserted_len as isize - edit.end.saturating_sub(edit.start) as isize;
    if !touched {
        if edit.is_empty() {
            if edit.start <= block.start {
                return block.start.saturating_add(inserted_len)
                    ..block.end.saturating_add(inserted_len);
            }
            return block.clone();
        }
        if block.end <= edit.start {
            return block.clone();
        }
        if block.start >= edit.end {
            return shift_signed(block.start, delta)..shift_signed(block.end, delta);
        }
    }
    if block.is_empty() {
        return edit.start..edit.start.saturating_add(inserted_len);
    }
    let start = if block.start < edit.start {
        block.start
    } else if block.start >= edit.end {
        shift_signed(block.start, delta)
    } else {
        edit.start
    };
    let end = if block.end <= edit.start {
        block.end
    } else if block.end >= edit.end {
        shift_signed(block.end, delta)
    } else {
        edit.start.saturating_add(inserted_len)
    };
    start..end.max(start)
}

/// Load state before the first capture/re-comparison; the failure state keeps the error so the user can retry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConflictDiffLoadState {
    Loading,
    Ready,
    Failed { message: String },
}

/// Merge-and-save state; failures keep the draft and distinguish whether retrying with the same binding is allowed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConflictDiffSaveState {
    Idle,
    Saving,
    Failed { message: String, retryable: bool },
    Saved { revision: DocumentRevision },
}

/// Freezes the common baseline and draft at capture start, for safe background merging and re-verification at install time.
#[derive(Clone, Debug)]
pub(crate) struct RebaseInput {
    pub(super) base: Arc<str>,
    pub(super) draft: String,
}

/// The background merge result keeps all inputs, so a late result cannot be applied to a changed draft or capture.
#[derive(Clone, Debug)]
pub(crate) struct PreparedRebase {
    pub(super) input: RebaseInput,
    pub(super) original: Arc<str>,
    pub(super) merged: Option<String>,
}

impl RebaseInput {
    /// Local text may be large, so the conservative merge runs on the capture worker thread instead of blocking the window event loop.
    pub(crate) fn prepare(self, original: Arc<str>) -> PreparedRebase {
        let merged = rebase_draft(&self.base, &self.draft, &original);
        PreparedRebase {
            input: self,
            original,
            merged,
        }
    }
}

/// Only calls the existing merge when all three inputs can be processed verbatim; its normalization step must not silently delete draft characters.
pub(super) fn rebase_draft(base: &str, draft: &str, original: &str) -> Option<String> {
    if draft == base || draft == original {
        Some(original.to_owned())
    } else if base == original {
        Some(draft.to_owned())
    } else if [base, draft, original]
        .iter()
        .any(|text| text.contains('\r') || text.starts_with('\u{feff}'))
    {
        None
    } else {
        match merge_three_way(base, draft, original) {
            ThreeWayMergeOutcome::Merged(text) => Some(text),
            ThreeWayMergeOutcome::Conflict(_) => None,
        }
    }
}

/// Complete pure state of the standalone Diff tab: frozen request, comparison, draft, staleness/capture/save states, and the active block.
#[derive(Clone, Debug)]
pub struct ConflictDiffModel {
    pub(super) request: ConflictDiffRequest,
    pub(super) comparison: Option<ConflictDiffComparison>,
    pub(super) draft: Option<ConflictDraft>,
    pub(super) load: ConflictDiffLoadState,
    pub(super) save: ConflictDiffSaveState,
    pub(super) stale: bool,
    pub(super) stale_notice: Option<String>,
    pub(super) capture_error: Option<String>,
    pub(super) capture_pending: bool,
    pub(super) capture_invalidated: bool,
    pub(super) rebase_conflict: bool,
    pub(super) active_block: Option<usize>,
}

impl ConflictDiffModel {
    /// Creates a loading-state model; the caller is responsible for starting the first background capture.
    #[must_use]
    pub fn new(request: ConflictDiffRequest) -> Self {
        Self {
            request,
            comparison: None,
            draft: None,
            load: ConflictDiffLoadState::Loading,
            save: ConflictDiffSaveState::Idle,
            stale: false,
            stale_notice: None,
            capture_error: None,
            capture_pending: false,
            capture_invalidated: false,
            rebase_conflict: false,
            active_block: None,
        }
    }

    #[must_use]
    pub fn request(&self) -> &ConflictDiffRequest {
        &self.request
    }

    #[must_use]
    pub fn comparison(&self) -> Option<&ConflictDiffComparison> {
        self.comparison.as_ref()
    }

    #[must_use]
    pub fn draft(&self) -> Option<&ConflictDraft> {
        self.draft.as_ref()
    }

    #[must_use]
    pub fn load_state(&self) -> &ConflictDiffLoadState {
        &self.load
    }

    #[must_use]
    pub fn save_state(&self) -> &ConflictDiffSaveState {
        &self.save
    }

    #[must_use]
    pub fn capture_pending(&self) -> bool {
        self.capture_pending
    }

    #[must_use]
    pub fn capture_error(&self) -> Option<&str> {
        self.capture_error.as_deref()
    }

    #[must_use]
    pub fn is_stale(&self) -> bool {
        self.stale
    }

    #[must_use]
    pub fn stale_notice(&self) -> Option<&str> {
        self.stale_notice.as_deref()
    }

    /// Marks that original and draft cannot be safely auto-merged, letting the view offer a keep-or-explicitly-discard recovery path.
    #[must_use]
    pub fn has_rebase_conflict(&self) -> bool {
        self.rebase_conflict
    }

    /// Freezes the old binding during capture; on failure it cannot be assumed that original or disk still matches the old comparison.
    pub fn begin_capture(&mut self) {
        self.capture_pending = true;
        self.capture_invalidated = false;
        self.capture_error = None;
        if self.comparison.is_none() {
            self.load = ConflictDiffLoadState::Loading;
        } else {
            self.stale = true;
        }
    }

    /// Capture failure: first load enters the failure state; when a comparison already exists (re-comparison failure), the original comparison and draft are kept and only the error is recorded.
    pub fn fail_capture(&mut self, message: String) {
        self.capture_pending = false;
        if self.comparison.is_none() {
            self.load = ConflictDiffLoadState::Failed { message };
        } else {
            self.capture_error = Some(message);
        }
    }

    /// The first capture requires an empty view with no mid-flight invalidation notice; it must not overwrite an existing draft through this path.
    pub fn install_initial_comparison(
        &mut self,
        capture: DiffCapture,
        outcome: DiffOutcome,
    ) -> Result<(), String> {
        if self.comparison.is_some() {
            return Err("已有比较不能作为首次捕获覆盖草稿".to_owned());
        }
        if self.capture_invalidated {
            return Err("捕获期间文件发生变化，请重新比较".to_owned());
        }
        let comparison = ConflictDiffComparison::new(capture, outcome)?;
        self.ensure_document_matches(&comparison)?;
        let draft = ConflictDraft::fresh(&comparison)?;
        self.active_block = draft
            .as_ref()
            .and_then(|draft| (!draft.blocks.is_empty()).then_some(0));
        self.comparison = Some(comparison);
        self.draft = draft;
        self.load = ConflictDiffLoadState::Ready;
        self.save = ConflictDiffSaveState::Idle;
        self.stale = false;
        self.stale_notice = None;
        self.capture_error = None;
        self.capture_pending = false;
        Ok(())
    }

    /// Copies only the text needed for merging; draft edits are frozen during capture and content is re-verified at install time.
    pub(crate) fn rebase_input(&self) -> Option<RebaseInput> {
        Some(RebaseInput {
            base: Arc::clone(&self.comparison.as_ref()?.capture.old.text),
            draft: self.draft.as_ref()?.text().to_owned(),
        })
    }

    /// Merges the draft and the new original against the old original baseline; when safety cannot be proven, the old binding and history are kept and saving is forbidden.
    pub fn install_recompare(
        &mut self,
        capture: DiffCapture,
        outcome: DiffOutcome,
    ) -> Result<(), String> {
        self.install_recompare_inner(capture, outcome, false, None)
    }

    /// Cross-checks the background merge result against the current draft, old baseline, and new snapshot, so late computation cannot slip past the binding.
    pub(crate) fn install_prepared_recompare(
        &mut self,
        capture: DiffCapture,
        outcome: DiffOutcome,
        prepared: Option<PreparedRebase>,
    ) -> Result<(), String> {
        self.install_recompare_inner(capture, outcome, false, prepared)
    }

    /// May only be called after the user confirms discarding the draft; capture failure or degradation still preserves the original draft.
    pub(crate) fn install_discarded_recompare(
        &mut self,
        capture: DiffCapture,
        outcome: DiffOutcome,
    ) -> Result<(), String> {
        if !self.rebase_conflict || !self.capture_pending {
            return Err("放弃草稿需要先确认重新比较".to_owned());
        }
        self.install_recompare_inner(capture, outcome, true, None)
    }

    /// Unified handling of both re-compare kinds, ensuring even a confirmed discard must pass identity, capture-generation, and complete-result validation.
    pub(super) fn install_recompare_inner(
        &mut self,
        capture: DiffCapture,
        outcome: DiffOutcome,
        discard_draft: bool,
        prepared: Option<PreparedRebase>,
    ) -> Result<(), String> {
        if self.comparison.is_none() {
            return self.install_initial_comparison(capture, outcome);
        }
        if self.capture_invalidated {
            return Err("捕获期间文件发生变化，请重新比较".to_owned());
        }
        let comparison = ConflictDiffComparison::new(capture, outcome)?;
        self.ensure_document_matches(&comparison)?;
        let previous_text = self.draft.as_ref().map(|draft| draft.text().to_owned());
        if previous_text.is_some() && comparison.is_readonly() {
            return Err("新的比较超出预算，已保留当前草稿与比较".to_owned());
        }
        let draft = if comparison.is_readonly() {
            None
        } else if discard_draft {
            ConflictDraft::fresh(&comparison)?
        } else if let Some(previous_text) = previous_text {
            let old_local = self
                .comparison
                .as_ref()
                .map(ConflictDiffComparison::local_text)
                .ok_or_else(|| "旧比较缺少原稿基线".to_owned())?;
            let new_local = comparison.local_text();
            let rebased = if let Some(prepared) = prepared {
                if prepared.input.base.as_ref() != old_local
                    || prepared.input.draft != previous_text
                    || prepared.original.as_ref() != new_local
                {
                    return Err("草稿或原稿在捕获期间变化，请重新比较".to_owned());
                }
                prepared.merged
            } else {
                rebase_draft(old_local, &previous_text, new_local)
            };
            let Some(rebased) = rebased else {
                self.rebase_conflict = true;
                return Err("修改重叠、内容歧义或超出安全合并限制".to_owned());
            };
            if rebased == new_local {
                ConflictDraft::fresh(&comparison)?
            } else {
                Some(ConflictDraft::preserved(&comparison, rebased)?)
            }
        } else {
            ConflictDraft::fresh(&comparison)?
        };
        let previous_active = self.active_block;
        let block_count = draft.as_ref().map_or(0, |draft| draft.blocks.len());
        self.active_block = previous_active
            .filter(|index| *index < block_count)
            .or_else(|| (block_count > 0).then_some(0));
        self.comparison = Some(comparison);
        self.draft = draft;
        self.load = ConflictDiffLoadState::Ready;
        self.save = ConflictDiffSaveState::Idle;
        self.stale = false;
        self.stale_notice = None;
        self.capture_error = None;
        self.capture_pending = false;
        self.rebase_conflict = false;
        Ok(())
    }

    /// Validates the capture target is still the same document frozen in the request, preventing late results or reused tabs from switching the comparison to another document.
    pub(super) fn ensure_document_matches(
        &self,
        comparison: &ConflictDiffComparison,
    ) -> Result<(), String> {
        if comparison.target().document_id != self.request.document_id {
            return Err("比较目标已切换为其他文档，拒绝安装".to_owned());
        }
        Ok(())
    }

    /// Staleness events arriving mid-capture are also recorded, so installing the async result does not clear newer notices.
    pub fn mark_stale(&mut self, notice: Option<String>) {
        if self.capture_pending {
            self.capture_invalidated = true;
        }
        if self.comparison.is_none() {
            return;
        }
        self.stale = true;
        if let Some(notice) = notice {
            self.stale_notice = Some(notice);
        }
    }

    #[must_use]
    pub fn is_ready(&self) -> bool {
        matches!(self.load, ConflictDiffLoadState::Ready)
    }

    #[must_use]
    pub fn is_readonly(&self) -> bool {
        self.comparison
            .as_ref()
            .is_some_and(ConflictDiffComparison::is_readonly)
    }

    #[must_use]
    pub fn blocks(&self) -> &[ConflictDiffBlockState] {
        self.draft.as_ref().map_or(&[][..], |draft| draft.blocks())
    }

    #[must_use]
    pub fn block(&self, index: usize) -> Option<&ConflictDiffBlockState> {
        self.draft
            .as_ref()
            .and_then(|draft| draft.blocks().get(index))
    }

    #[must_use]
    pub fn active_block_index(&self) -> Option<usize> {
        self.active_block
    }

    /// Jumps to the next diff block without wrapping at the end; returns the new active block index.
    pub fn next_block(&mut self) -> Option<usize> {
        let count = self.blocks().len();
        let next = match self.active_block {
            None => (count > 0).then_some(0),
            Some(index) => index.checked_add(1).filter(|next| *next < count),
        }?;
        self.active_block = Some(next);
        Some(next)
    }

    /// Jumps to the previous diff block without wrapping at the start; returns the new active block index.
    pub fn previous_block(&mut self) -> Option<usize> {
        let count = self.blocks().len();
        if count == 0 {
            return None;
        }
        let previous = match self.active_block {
            None => Some(count - 1),
            Some(0) => None,
            Some(index) => Some(index.saturating_sub(1)),
        }?;
        self.active_block = Some(previous);
        Some(previous)
    }

    /// Draft-editability gate: comparison complete and ready, not re-comparing, not saving/saved; a stale state
    /// still allows directly editing the draft (save and block actions are disabled separately), so the stale
    /// notice never locks in hand-edited content.
    #[must_use]
    pub fn can_edit_draft(&self) -> bool {
        !self.capture_pending
            && self.is_ready()
            && self.draft.is_some()
            && !matches!(
                self.save,
                ConflictDiffSaveState::Saving | ConflictDiffSaveState::Saved { .. }
            )
    }

    /// Pre-save gate: comparison complete, not stale, not re-comparing, not saving/saved; even when the draft
    /// equals disk or local, "merge and save" is still allowed so the port can finish convergence and conflict cleanup.
    #[must_use]
    pub fn can_save(&self) -> bool {
        !self.capture_pending
            && !self.stale
            && self.load == ConflictDiffLoadState::Ready
            && self.draft.is_some()
            && self
                .comparison
                .as_ref()
                .is_some_and(|comparison| comparison.result().is_some())
            && !matches!(
                self.save,
                ConflictDiffSaveState::Saving | ConflictDiffSaveState::Saved { .. }
            )
    }

    /// Whether the automatic action for a given block is available: the draft must be editable, the comparison not stale, and the block must still have a reliable range untouched by manual edits.
    #[must_use]
    pub fn can_apply_block(&self, index: usize) -> bool {
        self.can_edit_draft()
            && !self.stale
            && self
                .blocks()
                .get(index)
                .is_some_and(|block| block.action_enabled())
    }

    /// Applies direct text input; accepted only while the draft is editable, returning the replaced range so the view can position the caret.
    pub fn apply_user_text(&mut self, new_text: &str) -> Option<ConflictDiffEditResult> {
        if !self.can_edit_draft() {
            return None;
        }
        self.draft.as_mut()?.apply_user_text(new_text)
    }

    /// Applies an explicit user edit resolved by the view layer (Enter/paste/line operations, etc.), while still allowing draft modification in the stale state.
    pub fn apply_user_edit(
        &mut self,
        range: Range<usize>,
        replacement: &str,
    ) -> Option<ConflictDiffEditResult> {
        if !self.can_edit_draft() {
            return None;
        }
        self.draft.as_mut()?.apply_user_edit(range, replacement)
    }

    /// Undoes one draft step; undoing still works in the stale state to preserve the draft, but is rejected while saving/saved/re-comparing.
    pub fn undo(&mut self) -> Option<ConflictDiffEditResult> {
        if !self.can_edit_draft() {
            return None;
        }
        self.draft.as_mut()?.undo()
    }

    /// Redoes one draft step; the gate matches undo.
    pub fn redo(&mut self) -> Option<ConflictDiffEditResult> {
        if !self.can_edit_draft() {
            return None;
        }
        self.draft.as_mut()?.redo()
    }

    /// Applies "take disk / keep current / keep both" to the given block; stale, saving, re-comparing, degraded,
    /// or manually-overwritten blocks are explicitly rejected with the draft preserved, and on success the active
    /// block switches to that block for feedback.
    pub fn apply_block_choice(
        &mut self,
        index: usize,
        choice: BlockChoice,
    ) -> Result<ConflictDiffEditResult, ConflictDiffDraftError> {
        if self.comparison.is_none() {
            return Err(ConflictDiffDraftError::NotReady);
        }
        if self
            .comparison
            .as_ref()
            .is_some_and(ConflictDiffComparison::is_readonly)
        {
            return Err(ConflictDiffDraftError::ComparisonReadOnly);
        }
        if self.capture_pending {
            return Err(ConflictDiffDraftError::CapturePending);
        }
        match self.save {
            ConflictDiffSaveState::Saving => return Err(ConflictDiffDraftError::SaveInProgress),
            ConflictDiffSaveState::Saved { .. } => {
                return Err(ConflictDiffDraftError::AlreadySaved);
            }
            _ => {}
        }
        if self.stale {
            return Err(ConflictDiffDraftError::StaleComparison);
        }
        let Some(draft) = self.draft.as_mut() else {
            return Err(ConflictDiffDraftError::NotReady);
        };
        if index >= draft.blocks().len() {
            return Err(ConflictDiffDraftError::BlockOutOfRange);
        }
        let result = draft.apply_block_choice(index, choice)?;
        self.active_block = Some(index);
        Ok(result)
    }

    /// Generates one save request: freezes only the current binding and the full draft text without touching the
    /// original document; then sets the save state to Saving to prevent re-compare/re-save races, and failures
    /// restore retryable or stale states by error kind.
    pub fn begin_save(&mut self) -> Option<ConflictSaveRequest> {
        if !self.can_save() {
            return None;
        }
        let comparison = self.comparison.as_ref()?;
        let draft = self.draft.as_ref()?;
        let request = ConflictSaveRequest {
            target: comparison.target().clone(),
            local_identity: comparison.local_identity().clone(),
            resolved_text: draft.text().to_owned(),
        };
        self.save = ConflictDiffSaveState::Saving;
        Some(request)
    }

    /// Port reports save success: records the actual new revision and marks saved, so the close hook no longer warns about an unsaved draft.
    pub fn finish_save_ok(&mut self, outcome: ConflictSaveOutcome) {
        self.save = ConflictDiffSaveState::Saved {
            revision: outcome.saved_revision,
        };
        self.stale_notice = None;
        self.capture_error = None;
    }

    /// Port reports save failure: any failure keeps the draft and comparison display; Stale marks stale and
    /// requires re-comparison, while Failed keeps a retryable state (whether writing is still possible is decided
    /// by the port's next re-check).
    pub fn finish_save_error(&mut self, error: ConflictSaveError) {
        match error {
            ConflictSaveError::Stale { message } => {
                self.stale = true;
                self.stale_notice = Some(message.clone());
                self.save = ConflictDiffSaveState::Failed {
                    message,
                    retryable: false,
                };
            }
            ConflictSaveError::Failed { message } => {
                self.save = ConflictDiffSaveState::Failed {
                    message,
                    retryable: true,
                };
            }
        }
    }

    /// Unsaved-draft check: the brief closing phase after a successful save counts as clean; otherwise it depends on whether the draft diverges from the initial local text.
    #[must_use]
    pub fn has_unsaved_draft(&self) -> bool {
        if matches!(self.save, ConflictDiffSaveState::Saved { .. }) {
            return false;
        }
        self.draft.as_ref().is_some_and(ConflictDraft::is_dirty)
    }

    /// The tab title always puts the short "Compare" prefix first, so it stays distinguishable from the original
    /// tab even when the tab strip elides a long file name; the full file name remains in the title string for the
    /// tab hover tooltip.
    #[must_use]
    pub fn title(&self, chinese: bool) -> String {
        let path = self.target_path();
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| {
                if chinese {
                    "未命名".to_owned()
                } else {
                    "Untitled".to_owned()
                }
            });
        if chinese {
            format!("比较 · {name}")
        } else {
            format!("Compare · {name}")
        }
    }

    /// The target path bound by the current comparison; falls back to the request-frozen path before capture completes.
    #[must_use]
    pub fn target_path(&self) -> &Path {
        self.comparison
            .as_ref()
            .map(|comparison| comparison.target().target_path.as_path())
            .unwrap_or(self.request.target_path.as_path())
    }

    /// The current full draft text, for the view to sync the editor; returns an empty string before a draft exists.
    #[must_use]
    pub fn draft_text(&self) -> &str {
        self.draft.as_ref().map_or("", ConflictDraft::text)
    }
}
