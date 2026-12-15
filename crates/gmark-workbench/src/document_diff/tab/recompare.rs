// @author kongweiguang

use super::*;

/// 把块的草稿范围映射过一次编辑：未触碰块保持或平移；被触碰块按边界亲和性映射到
/// 新文本范围，保证后续撤销能通过对称的逆向映射恢复原范围。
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

/// 首次捕获/重比较前的加载状态；失败态保留错误以便用户重试。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConflictDiffLoadState {
    Loading,
    Ready,
    Failed { message: String },
}

/// 合并并保存的状态；失败保留草稿并区分是否可用同一绑定重试。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConflictDiffSaveState {
    Idle,
    Saving,
    Failed { message: String, retryable: bool },
    Saved { revision: DocumentRevision },
}

/// 冻结捕获开始时的共同基线和草稿，供后台安全合并并在安装时重新核对。
#[derive(Clone, Debug)]
pub(crate) struct RebaseInput {
    pub(super) base: Arc<str>,
    pub(super) draft: String,
}

/// 后台合并结果保留全部输入，避免迟到结果被应用于已变化的草稿或捕获。
#[derive(Clone, Debug)]
pub(crate) struct PreparedRebase {
    pub(super) input: RebaseInput,
    pub(super) original: Arc<str>,
    pub(super) merged: Option<String>,
}

impl RebaseInput {
    /// 本地文字可能较大，保守合并在捕获工作线程执行，不阻塞窗口事件循环。
    pub(crate) fn prepare(self, original: Arc<str>) -> PreparedRebase {
        let merged = rebase_draft(&self.base, &self.draft, &original);
        PreparedRebase {
            input: self,
            original,
            merged,
        }
    }
}

/// 只在三方输入可原样处理时调用既有合并；其规范化步骤不能静默删除草稿字符。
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

/// 独立 Diff 标签的完整纯状态：冻结请求、比较、草稿、陈旧/捕获/保存状态与活动块。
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
    /// 新建加载态模型；调用方负责启动首次后台捕获。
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

    /// 标记原稿与草稿无法安全自动合并，让视图提供保留或明确放弃的恢复路径。
    #[must_use]
    pub fn has_rebase_conflict(&self) -> bool {
        self.rebase_conflict
    }

    /// 捕获期间冻结旧绑定；失败时不能假定原稿或磁盘仍与旧比较一致。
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

    /// 捕获失败：首次加载进入失败态；已有比较（重比较失败）时保留原比较与草稿，仅记录错误。
    pub fn fail_capture(&mut self, message: String) {
        self.capture_pending = false;
        if self.comparison.is_none() {
            self.load = ConflictDiffLoadState::Failed { message };
        } else {
            self.capture_error = Some(message);
        }
    }

    /// 首次捕获必须为空视图且未收到途中失效通知，不能借此覆盖已有草稿。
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

    /// 仅复制需要合并的文本；草稿编辑在捕获期间冻结，安装时仍复核内容。
    pub(crate) fn rebase_input(&self) -> Option<RebaseInput> {
        Some(RebaseInput {
            base: Arc::clone(&self.comparison.as_ref()?.capture.old.text),
            draft: self.draft.as_ref()?.text().to_owned(),
        })
    }

    /// 按旧原稿基线合并草稿与新原稿；无法证明安全时保留旧绑定和历史，禁止保存。
    pub fn install_recompare(
        &mut self,
        capture: DiffCapture,
        outcome: DiffOutcome,
    ) -> Result<(), String> {
        self.install_recompare_inner(capture, outcome, false, None)
    }

    /// 将后台合并结果与当前草稿、旧基线和新快照核对，避免迟到计算越过绑定。
    pub(crate) fn install_prepared_recompare(
        &mut self,
        capture: DiffCapture,
        outcome: DiffOutcome,
        prepared: Option<PreparedRebase>,
    ) -> Result<(), String> {
        self.install_recompare_inner(capture, outcome, false, prepared)
    }

    /// 只有用户确认放弃草稿后才能调用；捕获失败或降级时仍保留原草稿。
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

    /// 统一处理两种重比，确保确认放弃也必须通过身份、捕获代次和完整结果校验。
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

    /// 校验捕获目标仍是请求冻结的同一文档，防止迟到结果或复用标签把比较切到别的文档。
    pub(super) fn ensure_document_matches(
        &self,
        comparison: &ConflictDiffComparison,
    ) -> Result<(), String> {
        if comparison.target().document_id != self.request.document_id {
            return Err("比较目标已切换为其他文档，拒绝安装".to_owned());
        }
        Ok(())
    }

    /// 捕获途中也记录新的过期事件，避免异步结果安装时清掉更新通知。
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

    /// 跳到下一差异块，末尾不回绕；返回新活动块下标。
    pub fn next_block(&mut self) -> Option<usize> {
        let count = self.blocks().len();
        let next = match self.active_block {
            None => (count > 0).then_some(0),
            Some(index) => index.checked_add(1).filter(|next| *next < count),
        }?;
        self.active_block = Some(next);
        Some(next)
    }

    /// 跳到上一差异块，开头不回绕；返回新活动块下标。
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

    /// 草稿可编辑条件：比较完整就绪、非重新比较中、非保存中/已保存；过期仍允许继续
    /// 直接编辑草稿（保存与块动作另行禁用），避免过期提示锁死手改内容。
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

    /// 保存前门禁：比较完整、非过期、非重新比较中、非保存中/已保存；草稿可等于磁盘或本地，
    /// 仍允许“合并并保存”让端口完成收敛与冲突清理。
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

    /// 指定块自动动作是否可用：既要草稿可编辑，又要比较未过期、块仍有可靠范围且未被手改。
    #[must_use]
    pub fn can_apply_block(&self, index: usize) -> bool {
        self.can_edit_draft()
            && !self.stale
            && self
                .blocks()
                .get(index)
                .is_some_and(|block| block.action_enabled())
    }

    /// 应用直接文本输入；只在草稿可编辑时接受，返回替换后的范围供视图定位光标。
    pub fn apply_user_text(&mut self, new_text: &str) -> Option<ConflictDiffEditResult> {
        if !self.can_edit_draft() {
            return None;
        }
        self.draft.as_mut()?.apply_user_text(new_text)
    }

    /// 应用视图层解析出的显式用户编辑（Enter/粘贴/行操作等），并保证过期态仍允许修改草稿。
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

    /// 撤销草稿一步；过期态仍可撤销保留草稿，保存中/已保存/重比较中拒绝。
    pub fn undo(&mut self) -> Option<ConflictDiffEditResult> {
        if !self.can_edit_draft() {
            return None;
        }
        self.draft.as_mut()?.undo()
    }

    /// 重做草稿一步；门禁与撤销一致。
    pub fn redo(&mut self) -> Option<ConflictDiffEditResult> {
        if !self.can_edit_draft() {
            return None;
        }
        self.draft.as_mut()?.redo()
    }

    /// 对指定块应用“采用磁盘/保留当前/两者保留”；过期、保存中、重比较中、既降级或块被
    /// 手改覆盖时明确拒绝并保留草稿，成功时把活动块切到该块便于反馈。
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

    /// 生成一次保存请求：只冻结当前绑定与草稿全文，不触碰原文档；随后把保存态置为 Saving
    /// 防止重比较/再次保存竞态，失败后按错误类型恢复可重试或过期状态。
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

    /// 端口报告保存成功：记录实际新修订并置为已保存，让关闭钩子不再提示草稿未保存。
    pub fn finish_save_ok(&mut self, outcome: ConflictSaveOutcome) {
        self.save = ConflictDiffSaveState::Saved {
            revision: outcome.saved_revision,
        };
        self.stale_notice = None;
        self.capture_error = None;
    }

    /// 端口报告保存失败：任何失败都保留草稿与比较显示；Stale 标陈旧并要求重新比较，
    /// Failed 保留可重试状态（是否仍可写由端口下次复核决定）。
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

    /// 未保存草稿判断：保存成功后的短暂关闭阶段视为干净，其余以草稿是否偏离初始本地文本为准。
    #[must_use]
    pub fn has_unsaved_draft(&self) -> bool {
        if matches!(self.save, ConflictDiffSaveState::Saved { .. }) {
            return false;
        }
        self.draft.as_ref().is_some_and(ConflictDraft::is_dirty)
    }

    /// 标签标题始终把短“比较”前缀放在最前，保证长文件名被标签栏省略时
    /// 仍能与原稿标签区分；完整文件名保留在标题字符串中供 Tab 悬浮提示读取。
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

    /// 当前比较绑定目标路径；尚未捕获完成时退回请求冻结路径。
    #[must_use]
    pub fn target_path(&self) -> &Path {
        self.comparison
            .as_ref()
            .map(|comparison| comparison.target().target_path.as_path())
            .unwrap_or(self.request.target_path.as_path())
    }

    /// 当前草稿全文，供视图同步编辑器；尚未产生草稿时返回空串。
    #[must_use]
    pub fn draft_text(&self) -> &str {
        self.draft.as_ref().map_or("", ConflictDraft::text)
    }
}
