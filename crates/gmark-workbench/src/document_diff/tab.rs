// @author kongweiguang

//! 独立外部冲突 Diff 标签的纯状态机：冻结目标与基线、可撤销草稿、逐块操作、
//! 手改范围保护、过期/重新比较与保存状态转换。
//!
//! 本模块不依赖 GPUI、文件系统或 `DocumentController`；所有磁盘读写与受保护写盘都经
//! `ConflictDiffPort`（见 `tab_save.rs`），这样纯状态转换可以脱离界面完整回归，也避免
//! 把 Diff 标签误当成共享文档视图。比较沿用既有约定：`capture.old` 是捕获时的本地
//! 编辑，`capture.new` 是磁盘版本；界面展示时左列磁盘、右列当前/结果。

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

/// 实际窗格内容宽度低于该阈值时切换为单列行内增删（与旧差异弹窗口径一致）。
pub const CONFLICT_DIFF_INLINE_BREAKPOINT_PX: f32 = 760.0;
/// 同一 `DocumentId` 在窗口内映射到稳定 `PaneItemId` 的盐值，保证重复打开只聚焦同一标签。
const CONFLICT_DIFF_ITEM_SALT: u128 = 0x676d_6172_6b5f_636f_6e66_6c69_6374_6162;
/// 单标签草稿撤销栈上限，避免长时间键入为整份文本保留无界历史；超出后丢弃最旧一步。
const MAX_DRAFT_HISTORY: usize = 256;

/// 判断实际窗格宽度是否需要行内布局；测试与视图共用同一阈值，避免窗口宽度替代窗格宽度。
#[must_use]
pub fn conflict_diff_uses_inline_layout(pane_width_px: f32) -> bool {
    pane_width_px > 0.0 && pane_width_px < CONFLICT_DIFF_INLINE_BREAKPOINT_PX
}

/// 由原文档身份派生稳定的 Diff 标签 `PaneItemId`：同一窗口重复打开同一文档只聚焦既有标签，
/// 不同文档或不同窗口保持独立；该 ID 不进入会话恢复，也不与共享文档租约关联。
#[must_use]
pub fn conflict_diff_item_id(document_id: DocumentId) -> PaneItemId {
    let raw = document_id.uuid().as_u128() ^ CONFLICT_DIFF_ITEM_SALT;
    PaneItemId::from_uuid(Uuid::from_u128(raw))
}

/// 打开独立 Diff 标签的冻结请求；只记录原文档身份与路径，不随当前焦点或后续切换改变。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictDiffRequest {
    pub document_id: DocumentId,
    pub target_path: PathBuf,
    /// 发起冲突入口的原始文档视图，仅保留诊断锚点；写盘目标始终按 `document_id` 绑定。
    pub source_item_id: Option<PaneItemId>,
}

impl ConflictDiffRequest {
    /// 以原文档与路径构造冻结请求；路径仅用于标题与端口捕获，不会用于定位焦点标签。
    #[must_use]
    pub fn new(document_id: DocumentId, target_path: impl Into<PathBuf>) -> Self {
        Self {
            document_id,
            target_path: target_path.into(),
            source_item_id: None,
        }
    }

    /// 附加发起入口的视图身份，仅作为诊断信息保存，不参与写盘目标解析。
    #[must_use]
    pub fn with_source_item(mut self, item_id: PaneItemId) -> Self {
        self.source_item_id = Some(item_id);
        self
    }

    /// 返回只含文件名的标题片段，避免界面暴露长路径。
    #[must_use]
    pub fn file_name(&self) -> String {
        self.target_path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_default()
    }
}

/// 一次成功捕获并校验过的外部冲突比较；保留完整快照与唯一落盘绑定。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictDiffComparison {
    capture: DiffCapture,
    outcome: DiffOutcome,
    target: MergeTarget,
    local_identity: FileIdentity,
}

impl ConflictDiffComparison {
    /// 校验宿主捕获绑定后才允许生成可写比较：必须绑定同一文档、基线修订、本地身份与
    /// 磁盘身份，防止 UI 或迟到任务把外部冲突写到其它文档或过期磁盘快照上。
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

/// 独立 Diff 标签中单个差异块的草稿映射与保护状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictDiffBlockState {
    pub index: usize,
    pub kind: DiffBlockKind,
    pub old_range: Range<u64>,
    pub new_range: Range<u64>,
    pub old_lines: Range<usize>,
    pub new_lines: Range<usize>,
    /// 本地快照中的块文本（“保留当前”）。
    pub old_text: String,
    /// 磁盘快照中的块文本（“采用磁盘”）。
    pub disk_text: String,
    /// 块在草稿中的当前字节范围；重新比较发现草稿不匹配新本地快照时为 `None`。
    pub draft_range: Option<Range<usize>>,
    /// 最近一次仍保持对齐的自动选择；手改或脱离基线后为 `None`。
    pub choice: Option<BlockChoice>,
    /// 手改与块范围重叠后置真，逐块动作必须保持禁用以免覆盖手改。
    pub manually_edited: bool,
}

impl ConflictDiffBlockState {
    /// 仅当块仍有可靠草稿范围且未被手改触碰时允许自动逐块动作。
    #[must_use]
    pub const fn action_enabled(&self) -> bool {
        self.draft_range.is_some() && !self.manually_edited
    }
}

/// 一次草稿编辑后在新文本中的范围，供视图把光标放到安全位置。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictDiffEditResult {
    pub range: Range<usize>,
}

/// 逐块动作已被拒绝的原因；界面据此保留手改并在需要时提示下一步。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConflictDiffDraftError {
    /// 草稿缓冲区范围失效（防御性拒绝，绝不覆盖未知文本）。
    InvalidRange,
    /// 请求的块下标不存在。
    BlockOutOfRange,
    /// 重新比较后草稿已被手改，旧块坐标不再可信，自动动作保持停用。
    BlockDetached,
    /// 该块已与手改范围重叠，自动动作被禁用。
    BlockManuallyEdited,
    /// 当前比较仍是只读降级，不能生成草稿或块动作。
    ComparisonReadOnly,
    /// 比较尚未就绪或已被加载失败替换。
    NotReady,
    /// 重新比较进行中，先等待新基线安装，避免把旧坐标写进新绑定。
    CapturePending,
    /// 比较已陈旧（原文档或磁盘再变），需重新比较后再操作。
    StaleComparison,
    /// 保存进行中，草稿与绑定已冻结。
    SaveInProgress,
    /// 保存已成功，后续编辑/保存等待标签关闭。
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
    /// 编辑前文本中的替换范围；撤销/重做据此应用正向或逆向编辑。
    range: Range<usize>,
    removed: String,
    inserted: String,
    /// 记录所有被本次编辑触碰的块状态与范围，撤销/重做时精确恢复；未触碰块仍由
    /// `apply_plain_edit` 的位移保证对称还原，避免跨块删除/插入后范围不可逆。
    changes: Vec<BlockStateChange>,
}

/// 标签自持的可撤销草稿：文本、差异块映射与历史均不写入原文档或 Controller。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictDraft {
    text: String,
    initial_text: String,
    blocks: Vec<ConflictDiffBlockState>,
    undo: Vec<DraftHistoryEntry>,
    redo: Vec<DraftHistoryEntry>,
}

impl ConflictDraft {
    /// 从完整比较生成初始草稿：草稿等于当前本地编辑，所有块默认“保留当前”，
    /// 保证打开比较尚未操作时不会改变原稿语义。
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

    /// 重新比较时保留用户草稿：文本原样保留但把块动作标为停用（范围置空），
    /// 因为新比较的块坐标基于新的本地快照，不能拿去覆盖可能已手改的草稿。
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

    /// 草稿文本偏离本次捕获本地快照时视为未保存；撤销回原稿后自动恢复干净。
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.text != self.initial_text
    }

    /// 接收原生编辑控件给出的新全文，推导最小替换范围后走统一编辑管线，
    /// 使直接键入、粘贴、IME 提交与删除都精确更新块范围和手改保护。
    pub(crate) fn apply_user_text(&mut self, new_text: &str) -> Option<ConflictDiffEditResult> {
        if new_text == self.text {
            return None;
        }
        let (range, replacement) = minimal_text_edit(&self.text, new_text);
        self.apply_edit_internal(range, &replacement, None).ok()
    }

    /// 按显式范围执行一次用户编辑；越界或非字符边界直接拒绝，避免破坏草稿 UTF-8。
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

    /// 执行逐块动作：只替换该块草稿范围；若草稿范围内容与块状态记录不符（可能被未知
    /// 编辑改动），拒绝覆盖并把块标为手改，防止“选择其他块”悄悄抹掉用户文字。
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
            // 防御性降级：范围内容与记录不符时不再信任自动动作，保留现有文本并禁用该块。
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

    /// 撤销最近一步；文本范围、块范围与块选择状态一并恢复，保证撤销后自动动作可用性一致。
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

    /// 重做最近一次被撤销的编辑，与撤销严格对称地恢复范围与块状态。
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

    /// 统一编辑管线：先记录块状态变化，再替换文本并平移所有块范围，最后写入历史。
    /// 任何失败都发生在实际修改前，因此不会留下半更新的草稿或块映射。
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

    /// 仅替换文本并同步平移所有仍对齐的块范围；块选择/手改标记由调用方按历史或编辑来源
    /// 单独恢复，这样撤销与重做可以复用同一套范围平移逻辑且保持对称。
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

/// 读取比较阶段的自动选择与草稿切片是否一致，防止未知改动被下一回块动作覆盖。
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

/// 从快照按 `u64` 范围切片并校验 UTF-8 边界，越界直接报错而不是截断。
fn snapshot_piece<'a>(text: &'a str, range: &Range<u64>) -> Result<&'a str, String> {
    let start = usize::try_from(range.start).map_err(|_| "块范围起点溢出".to_owned())?;
    let end = usize::try_from(range.end).map_err(|_| "块范围终点溢出".to_owned())?;
    text.get(start..end)
        .ok_or_else(|| "块范围不是有效的 UTF-8 快照范围".to_owned())
}

/// 校验编辑范围位于 UTF-8 边界内，任何越界/反序/切码点输入都拒绝进入草稿。
fn valid_text_range(text: &str, range: &Range<usize>) -> bool {
    range.start <= range.end
        && range.end <= text.len()
        && text.is_char_boundary(range.start)
        && text.is_char_boundary(range.end)
}

/// 推导两版文本之间的最小单段替换范围：原生编辑控件只产生一次连续修改，
/// 用公共前后缀还原替换范围即可用于块范围映射；边界回退保证不切在 UTF-8 码点内部。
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

/// 判断一次编辑是否触碰块范围：块内非空编辑直接重叠；空插入只在块内部触碰；
/// 空块只要编辑经过其单点即触碰（保守防止覆盖插在插入块位置的手打字）。
fn range_touches_block(edit: &Range<usize>, block: &Range<usize>) -> bool {
    if block.is_empty() {
        let point = block.start;
        if edit.is_empty() {
            edit.start == point
        } else {
            edit.start <= point && point <= edit.end
        }
    } else if edit.is_empty() {
        // 边界插入也视为触碰相邻块：光标落在块首/块尾输入时，不让后续自动动作按旧坐标
        // 重写该块；普通块间上下文（不在任一块范围内）仍不影响其它块。
        edit.start >= block.start && edit.start <= block.end
    } else {
        edit.start < block.end && edit.end > block.start
    }
}

/// 在大小未知的有符号偏移中安全平移；负增量不会下溢到非法范围。
fn shift_signed(value: usize, delta: isize) -> usize {
    if delta >= 0 {
        value.saturating_add(delta as usize)
    } else {
        value.saturating_sub(delta.unsigned_abs())
    }
}

mod recompare;
pub use recompare::*;
