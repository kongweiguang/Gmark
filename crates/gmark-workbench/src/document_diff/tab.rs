// @author kongweiguang

//! 独立外部冲突 Diff 标签的纯状态机：冻结目标与基线、可撤销草稿、逐块操作、
//! 手改范围保护、过期/重新比较与保存状态转换。
//!
//! 本模块不依赖 GPUI、文件系统或 `DocumentController`；所有磁盘读写与受保护写盘都经
//! `ConflictDiffPort`（见 `tab_save.rs`），这样纯状态转换可以脱离界面完整回归，也避免
//! 把 Diff 标签误当成共享文档视图。比较沿用既有约定：`capture.old` 是捕获时的本地
//! 编辑，`capture.new` 是磁盘版本；界面展示时左列磁盘、右列当前/结果。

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

/// 把块的草稿范围映射过一次编辑：未触碰块保持或平移；被触碰块按边界亲和性映射到
/// 新文本范围，保证后续撤销能通过对称的逆向映射恢复原范围。
fn transform_block_range(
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
    base: Arc<str>,
    draft: String,
}

/// 后台合并结果保留全部输入，避免迟到结果被应用于已变化的草稿或捕获。
#[derive(Clone, Debug)]
pub(crate) struct PreparedRebase {
    input: RebaseInput,
    original: Arc<str>,
    merged: Option<String>,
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
fn rebase_draft(base: &str, draft: &str, original: &str) -> Option<String> {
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
    request: ConflictDiffRequest,
    comparison: Option<ConflictDiffComparison>,
    draft: Option<ConflictDraft>,
    load: ConflictDiffLoadState,
    save: ConflictDiffSaveState,
    stale: bool,
    stale_notice: Option<String>,
    capture_error: Option<String>,
    capture_pending: bool,
    capture_invalidated: bool,
    rebase_conflict: bool,
    active_block: Option<usize>,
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
    fn install_recompare_inner(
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
    fn ensure_document_matches(&self, comparison: &ConflictDiffComparison) -> Result<(), String> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document_diff::{
        DEFAULT_DIFF_BUDGET, DiffCancellation, DiffSnapshot, compute_diff,
        degraded_oversize_outcome,
    };
    use std::sync::Arc;

    /// 构造带稳定身份与路径的测试快照。
    fn identity(path: &str, len: u64, modified: u128, platform: &str) -> FileIdentity {
        FileIdentity {
            canonical_path: PathBuf::from(path),
            len,
            modified_nanos: Some(modified),
            platform_id: Some(Arc::from(platform)),
        }
    }

    /// 在两个修改块上构造完整外部冲突模型：本地为“本地一 / 保持 / 本地二”，
    /// 磁盘为“磁盘一 / 保持 / 磁盘二”，便于验证逐块动作只改对应范围。
    fn sample_model() -> (ConflictDiffModel, MergeTarget) {
        let document_id = DocumentId::new();
        let base_revision = DocumentRevision(7);
        let local_identity = identity("C:\\docs\\note.md", 80, 10, "local");
        let disk_identity = identity("C:\\docs\\note.md", 90, 20, "disk");
        let local = "local-one\nkeep\nlocal-two\n";
        let disk = "disk-one\nkeep\ndisk-two\n";
        let old = DiffSnapshot::shared(document_id, base_revision, local_identity.clone(), local);
        let new = DiffSnapshot::plain(disk).with_identity(disk_identity.clone());
        let target = MergeTarget {
            document_id,
            target_path: PathBuf::from("C:\\docs\\note.md"),
            base_revision,
            disk_identity,
        };
        let capture = DiffCapture {
            scenario: DiffScenario::ExternalConflict,
            document_id: Some(document_id),
            target_path: Some(target.target_path.clone()),
            old,
            new,
            target: Some(target.clone()),
            oversize: None,
        };
        let outcome = compute_diff(
            &capture.old,
            &capture.new,
            &DEFAULT_DIFF_BUDGET,
            &DiffCancellation::new(),
        )
        .expect("compute diff");
        let request = ConflictDiffRequest::new(document_id, target.target_path.clone());
        let mut model = ConflictDiffModel::new(request);
        model.begin_capture();
        model
            .install_initial_comparison(capture, outcome)
            .expect("install comparison");
        (model, target)
    }

    /// 构造同一文档的新捕获，使回归覆盖真实的修订更新而非只替换草稿文本。
    fn recompare_capture(
        target: &MergeTarget,
        local: &str,
        disk: &str,
    ) -> (DiffCapture, DiffOutcome) {
        let revision = DocumentRevision(target.base_revision.0 + 1);
        let local_identity = identity("C:\\docs\\note.md", 101, 30, "local-new");
        let disk_identity = identity("C:\\docs\\note.md", 111, 40, "disk-new");
        let capture = DiffCapture {
            scenario: DiffScenario::ExternalConflict,
            document_id: Some(target.document_id),
            target_path: Some(target.target_path.clone()),
            old: DiffSnapshot::shared(target.document_id, revision, local_identity, local),
            new: DiffSnapshot::plain(disk).with_identity(disk_identity.clone()),
            target: Some(MergeTarget {
                document_id: target.document_id,
                target_path: target.target_path.clone(),
                base_revision: revision,
                disk_identity,
            }),
            oversize: None,
        };
        let outcome = compute_diff(
            &capture.old,
            &capture.new,
            &DEFAULT_DIFF_BUDGET,
            &DiffCancellation::new(),
        )
        .expect("compute recompare");
        (capture, outcome)
    }

    /// 手改与原稿在不同位置更新时，保存的新修订必须包含双方修改。
    #[test]
    fn recompare_merges_independent_manual_and_original_edits() {
        let (mut model, target) = sample_model();
        model
            .apply_user_text("draft-one\nkeep\nlocal-two\n")
            .expect("edit draft");
        model.mark_stale(None);
        let (capture, outcome) = recompare_capture(
            &target,
            "local-one\nkeep\nnew-original-two\n",
            "disk-one\nkeep\ndisk-two\n",
        );
        model.begin_capture();
        model
            .install_recompare(capture, outcome)
            .expect("recompare");
        let request = model.begin_save().expect("safe merged save");
        assert_eq!(request.target.base_revision, DocumentRevision(8));
        assert_eq!(request.resolved_text, "draft-one\nkeep\nnew-original-two\n");
    }

    /// 通过选择磁盘块产生的草稿同样与原稿基线绑定，不能覆盖后续原稿输入。
    #[test]
    fn recompare_merges_independent_selected_block_and_original_edits() {
        let (mut model, target) = sample_model();
        model
            .apply_block_choice(0, BlockChoice::KeepIncoming)
            .expect("select disk block");
        model.mark_stale(None);
        let (capture, outcome) = recompare_capture(
            &target,
            "local-one\nkeep\nnew-original-two\n",
            "disk-one\nkeep\ndisk-two\n",
        );
        model.begin_capture();
        model
            .install_recompare(capture, outcome)
            .expect("recompare");
        let request = model.begin_save().expect("safe merged save");
        assert_eq!(request.resolved_text, "disk-one\nkeep\nnew-original-two\n");
    }

    /// 同一位置修改无法自动判定取舍，必须保留旧草稿且禁止绑定新修订保存。
    #[test]
    fn recompare_rejects_overlapping_draft_and_original_edits() {
        let (mut model, target) = sample_model();
        model
            .apply_user_text("draft-one\nkeep\nlocal-two\n")
            .expect("edit draft");
        let previous_draft = model.draft_text().to_owned();
        model.mark_stale(None);
        let (capture, outcome) = recompare_capture(
            &target,
            "original-one\nkeep\nlocal-two\n",
            "disk-one\nkeep\ndisk-two\n",
        );
        model.begin_capture();
        assert!(model.install_recompare(capture, outcome).is_err());
        assert_eq!(model.draft_text(), previous_draft);
        assert!(!model.can_save());
        assert!(model.begin_save().is_none());
        assert_eq!(
            model.comparison().unwrap().target().base_revision,
            target.base_revision
        );
    }

    /// 复刻 QA4 的首行手改加原稿追加，不能把缺少追加内容的草稿写到新修订。
    #[test]
    fn recompare_preserves_the_qa4_original_append() {
        let (_, target) = sample_model();
        let (first, first_diff) = recompare_capture(&target, "original local\n", "external disk\n");
        let first_target = first.target.clone().expect("first target");
        let mut model = ConflictDiffModel::new(ConflictDiffRequest::new(
            target.document_id,
            target.target_path.clone(),
        ));
        model.begin_capture();
        model
            .install_initial_comparison(first, first_diff)
            .expect("initial capture");
        model
            .apply_user_edit(0..0, "manual draft: ")
            .expect("edit draft");
        model.mark_stale(None);
        let (fresh, fresh_diff) = recompare_capture(
            &first_target,
            "original local\nNEW ORIGINAL EDIT\n",
            "external disk\n",
        );
        model.begin_capture();
        match model.install_recompare(fresh, fresh_diff) {
            Ok(()) => {
                let request = model.begin_save().expect("merged save");
                assert!(request.resolved_text.contains("manual draft:"));
                assert!(request.resolved_text.contains("NEW ORIGINAL EDIT"));
            }
            Err(error) => {
                model.fail_capture(error);
                assert_eq!(model.draft_text(), "manual draft: original local\n");
                assert!(model.has_rebase_conflict());
                assert!(model.begin_save().is_none());
            }
        }
    }

    /// 重叠失败后重复重比、撤销/重做和捕获中再次变化均不得绕过旧基线。
    #[test]
    fn conflicting_recompare_preserves_history_until_a_safe_retry() {
        let (mut model, target) = sample_model();
        model
            .apply_user_text("draft-one\nkeep\nlocal-two\n")
            .unwrap();
        let changed = "original-one\nkeep\nlocal-two\n";
        for _ in 0..2 {
            let (capture, outcome) =
                recompare_capture(&target, changed, "disk-one\nkeep\ndisk-two\n");
            model.begin_capture();
            let error = model
                .install_recompare(capture, outcome)
                .expect_err("overlap");
            model.fail_capture(error);
            assert!(model.has_rebase_conflict());
            assert!(model.has_unsaved_draft());
            assert!(model.begin_save().is_none());
            assert_eq!(model.draft_text(), "draft-one\nkeep\nlocal-two\n");
        }
        model.undo().expect("undo remains available");
        model.redo().expect("redo remains available");
        assert!(model.begin_save().is_none());
        model.undo().expect("undo to old original");
        let (capture, outcome) = recompare_capture(&target, changed, "disk-one\nkeep\ndisk-two\n");
        model.begin_capture();
        model.mark_stale(None);
        let error = model
            .install_recompare(capture, outcome)
            .expect_err("late change");
        model.fail_capture(error);
        assert!(model.begin_save().is_none());
        assert_eq!(model.draft_text(), "local-one\nkeep\nlocal-two\n");
        let (capture, outcome) = recompare_capture(&target, changed, "disk-one\nkeep\ndisk-two\n");
        model.begin_capture();
        model
            .install_recompare(capture, outcome)
            .expect("safe retry");
        let request = model.begin_save().expect("current original can be saved");
        assert_eq!(request.resolved_text, changed);
    }

    /// 确认重置也只在新捕获有效后生效；错误、降级和途中失效都保留旧草稿。
    #[test]
    fn confirmed_discard_requires_a_fresh_successful_capture() {
        let (mut model, target) = sample_model();
        model
            .apply_user_text("draft-one\nkeep\nlocal-two\n")
            .unwrap();
        let changed = "original-one\nkeep\nlocal-two\n";
        let (capture, outcome) = recompare_capture(&target, changed, "disk-one\nkeep\ndisk-two\n");
        model.begin_capture();
        let error = model
            .install_recompare(capture, outcome)
            .expect_err("overlap");
        model.fail_capture(error);
        let preserved = model.draft_text().to_owned();
        model.begin_capture();
        model.fail_capture("read failed".to_owned());
        assert_eq!(model.draft_text(), preserved);
        assert!(model.begin_save().is_none());
        let (capture, outcome) = recompare_capture(&target, changed, "disk-one\nkeep\ndisk-two\n");
        model.begin_capture();
        model.mark_stale(None);
        let error = model
            .install_discarded_recompare(capture, outcome)
            .expect_err("late change");
        model.fail_capture(error);
        assert_eq!(model.draft_text(), preserved);
        assert!(model.begin_save().is_none());
        let (capture, outcome) = recompare_capture(&target, changed, "disk-one\nkeep\ndisk-two\n");
        model.begin_capture();
        model
            .install_discarded_recompare(capture, outcome)
            .expect("confirmed fresh reset");
        assert!(!model.has_unsaved_draft());
        assert_eq!(
            model
                .begin_save()
                .expect("save fresh original")
                .resolved_text,
            changed
        );
    }

    /// 初始状态保持本地原文为草稿，避免打开比较时意外改变原稿语义。
    #[test]
    fn fresh_model_starts_from_local_edit_and_keeps_blocks_aligned() {
        let (model, _) = sample_model();
        assert!(model.is_ready());
        assert!(!model.has_unsaved_draft());
        assert!(!model.is_stale());
        assert_eq!(model.blocks().len(), 2);
        assert_eq!(model.draft_text(), "local-one\nkeep\nlocal-two\n");
        assert_eq!(model.active_block_index(), Some(0));
        for block in model.blocks() {
            assert_eq!(block.choice, Some(BlockChoice::KeepLocal));
            assert!(!block.manually_edited);
            assert!(block.action_enabled());
        }
        assert!(model.can_save());
        assert_eq!(model.title(true), "比较 · note.md");
        assert_eq!(model.title(false), "Compare · note.md");
    }

    /// 逐块动作只替换对应草稿范围；后续块范围随之准确平移，且可撤销/重做。
    #[test]
    fn block_actions_only_change_their_range_and_undo_redo() {
        let (mut model, _) = sample_model();
        let first_range = model
            .block(0)
            .and_then(|block| block.draft_range.clone())
            .expect("range");
        let second_range = model
            .block(1)
            .and_then(|block| block.draft_range.clone())
            .expect("range");
        let result = model
            .apply_block_choice(0, BlockChoice::KeepIncoming)
            .expect("apply disk to first");
        assert_eq!(
            result.range,
            first_range.start..first_range.start + "disk-one\n".len(),
            "edit result points at the replacement range in new draft coordinates"
        );
        assert_eq!(model.draft_text(), "disk-one\nkeep\nlocal-two\n");
        assert_eq!(
            model.block(0).expect("block").choice,
            Some(BlockChoice::KeepIncoming)
        );
        let shifted_second = model
            .block(1)
            .and_then(|b| b.draft_range.clone())
            .expect("range");
        let delta = "disk-one\n".len() as isize - "local-one\n".len() as isize;
        assert_eq!(
            shifted_second.start as isize,
            second_range.start as isize + delta
        );
        assert!(model.has_unsaved_draft());
        assert!(model.can_apply_block(1));

        // 对第二个块执行“两者保留”：只替换其平移后的范围，不触碰第一个块的新文本。
        model
            .apply_block_choice(1, BlockChoice::KeepBoth)
            .expect("keep both second");
        assert_eq!(model.draft_text(), "disk-one\nkeep\nlocal-two\ndisk-two\n");
        assert_eq!(
            model.block(1).expect("block").choice,
            Some(BlockChoice::KeepBoth)
        );

        // 撤销恢复第二个块，再次撤销恢复第一个块。
        assert!(model.undo().is_some());
        assert_eq!(model.draft_text(), "disk-one\nkeep\nlocal-two\n");
        assert_eq!(
            model.block(1).expect("block").choice,
            Some(BlockChoice::KeepLocal)
        );
        assert!(model.undo().is_some());
        assert_eq!(model.draft_text(), "local-one\nkeep\nlocal-two\n");
        assert_eq!(
            model.block(0).expect("block").choice,
            Some(BlockChoice::KeepLocal)
        );
        assert!(!model.has_unsaved_draft());

        // 重做两步恢复两块选择与范围。
        assert!(model.redo().is_some());
        assert!(model.redo().is_some());
        assert_eq!(model.draft_text(), "disk-one\nkeep\nlocal-two\ndisk-two\n");
        assert_eq!(
            model.block(0).expect("block").choice,
            Some(BlockChoice::KeepIncoming)
        );
    }

    /// 直接手改重叠第一个块后，仅该块动作禁用；第二个块仍可动作且不会覆盖手改，
    /// 撤销手改后第一个块恢复可动作与原有范围。
    #[test]
    fn manual_edit_disables_only_touched_block_and_preserves_text() {
        let (mut model, _) = sample_model();
        let first_range = model
            .block(0)
            .and_then(|b| b.draft_range.clone())
            .expect("range");
        // 在第一个块中间插入“手写”。
        let insert_at = first_range.start + "local".len();
        model
            .apply_user_edit(insert_at..insert_at, "手写")
            .expect("manual edit");
        assert_eq!(model.draft_text(), "local手写-one\nkeep\nlocal-two\n");
        assert!(model.block(0).expect("block").manually_edited);
        assert!(!model.can_apply_block(0));
        assert!(model.can_apply_block(1));
        assert_eq!(
            model.apply_block_choice(0, BlockChoice::KeepIncoming),
            Err(ConflictDiffDraftError::BlockManuallyEdited)
        );

        // 第二个块仍能按平移后的范围采用磁盘，且手写保留。
        model
            .apply_block_choice(1, BlockChoice::KeepIncoming)
            .expect("second block stays actionable");
        assert_eq!(model.draft_text(), "local手写-one\nkeep\ndisk-two\n");
        assert!(model.draft_text().contains("手写"));

        // 撤销两次回到原文，手改标记与第一个块可用性一起恢复。
        assert!(model.undo().is_some());
        assert!(model.undo().is_some());
        assert_eq!(model.draft_text(), "local-one\nkeep\nlocal-two\n");
        assert!(!model.block(0).expect("block").manually_edited);
        assert!(model.can_apply_block(0));
        assert!(!model.has_unsaved_draft());
    }

    /// 把整段跨块删除后再重做应保持后续块范围有效，未受影响块仍能精确动作。
    #[test]
    fn cross_block_user_edit_touches_all_overlapping_blocks_and_keeps_later_blocks_usable() {
        let (mut model, _) = sample_model();
        let first = model
            .block(0)
            .and_then(|b| b.draft_range.clone())
            .expect("range");
        let second = model
            .block(1)
            .and_then(|b| b.draft_range.clone())
            .expect("range");
        // 删除从第一块末尾到第二块开头，跨越 keep 区域并触碰两块边界。
        let start = first.end.saturating_sub(2);
        let end = second.start + 2;
        model
            .apply_user_edit(start..end, "")
            .expect("cross-block delete");
        assert!(model.block(0).expect("block").manually_edited);
        assert!(model.block(1).expect("block").manually_edited);
        let edited = model.draft_text().to_owned();
        assert!(model.undo().is_some());
        assert_eq!(model.draft_text(), "local-one\nkeep\nlocal-two\n");
        assert_eq!(
            model.block(0).and_then(|b| b.draft_range.clone()),
            Some(first.clone()),
            "undo must restore first block range exactly"
        );
        assert_eq!(
            model.block(1).and_then(|b| b.draft_range.clone()),
            Some(second.clone()),
            "undo must restore second block range exactly"
        );
        assert!(model.can_apply_block(0));
        assert!(model.can_apply_block(1));
        assert!(model.redo().is_some());
        assert_eq!(model.draft_text(), edited);
        // 重做后两块仍被手改保护，自动动作不能覆盖已删除后的文本。
        assert!(model.block(0).is_some_and(|b| b.manually_edited));
        assert!(model.block(1).is_some_and(|b| b.manually_edited));
    }

    /// 保存中冻结编辑与二次保存；Failed 保留草稿可重试，Stale 标过期并禁用旧绑定操作，
    /// 重新比较刷新绑定同时保留用户草稿，但块动作因脱离基线而停用。
    #[test]
    fn save_failure_and_stale_recompare_keep_draft_without_crossing_bindings() {
        let (mut model, target) = sample_model();
        model.apply_user_edit(0..0, "手改: ").expect("manual edit");
        let draft_before = model.draft_text().to_owned();
        let request = model.begin_save().expect("save request");
        assert_eq!(request.resolved_text, draft_before);
        assert_eq!(request.target, target);
        assert_eq!(request.local_identity.platform_id.as_deref(), Some("local"));
        assert!(!model.can_save());
        assert!(!model.can_edit_draft());
        assert!(model.begin_save().is_none());
        assert_eq!(model.apply_user_text("ignored"), None);

        model.finish_save_error(ConflictSaveError::Failed {
            message: "磁盘忙".to_owned(),
        });
        assert!(model.can_save());
        assert!(model.can_edit_draft());
        assert_eq!(model.draft_text(), draft_before);
        assert!(model.has_unsaved_draft());

        // 重新保存遇到 Stale：草稿保留，旧绑定禁用保存与块动作。
        let _ = model.begin_save().expect("retry save");
        model.finish_save_error(ConflictSaveError::Stale {
            message: "磁盘已变化".to_owned(),
        });
        assert!(model.is_stale());
        assert!(!model.can_save());
        assert!(!model.can_apply_block(0));
        assert_eq!(model.draft_text(), draft_before);
        assert!(model.can_edit_draft());
        assert_eq!(
            model.apply_block_choice(0, BlockChoice::KeepIncoming),
            Err(ConflictDiffDraftError::StaleComparison)
        );

        // 重新比较返回新绑定与新的本地快照：草稿仍保留，块动作脱离旧坐标。
        let new_local = "local-one\nkeep\nlocal-two\n";
        let new_disk = "new-disk\nkeep\nlocal-two\n";
        let local_identity = identity("C:\\docs\\note.md", 101, 30, "local-new");
        let disk_identity = identity("C:\\docs\\note.md", 111, 40, "disk-new");
        let new_revision = DocumentRevision(9);
        let old = DiffSnapshot::shared(target.document_id, new_revision, local_identity, new_local);
        let new = DiffSnapshot::plain(new_disk).with_identity(disk_identity.clone());
        let new_target = MergeTarget {
            document_id: target.document_id,
            target_path: target.target_path.clone(),
            base_revision: new_revision,
            disk_identity,
        };
        let capture = DiffCapture {
            scenario: DiffScenario::ExternalConflict,
            document_id: Some(target.document_id),
            target_path: Some(target.target_path.clone()),
            old,
            new,
            target: Some(new_target.clone()),
            oversize: None,
        };
        let outcome = compute_diff(
            &capture.old,
            &capture.new,
            &DEFAULT_DIFF_BUDGET,
            &DiffCancellation::new(),
        )
        .expect("recompare diff");
        model.begin_capture();
        model
            .install_recompare(capture, outcome)
            .expect("recompare install");
        assert!(!model.is_stale());
        assert!(model.can_save());
        assert_eq!(model.draft_text(), draft_before);
        assert!(
            model
                .blocks()
                .iter()
                .all(|block| block.draft_range.is_none())
        );
        assert!(!model.can_apply_block(0));
        let next_request = model
            .begin_save()
            .expect("save preserved draft with new binding");
        assert_eq!(next_request.target, new_target);
        assert_eq!(next_request.resolved_text, draft_before);
        model.finish_save_ok(ConflictSaveOutcome {
            saved_revision: DocumentRevision(10),
        });
        assert!(!model.has_unsaved_draft());
        assert!(!model.can_save());
        assert_eq!(
            model.save_state().clone(),
            ConflictDiffSaveState::Saved {
                revision: DocumentRevision(10),
            }
        );
    }

    /// 重新比较后草稿恰等于新本地快照时，重建干净比较并恢复块动作与默认保留当前。
    #[test]
    fn recompare_equal_to_new_local_snapshot_resets_clean_comparison() {
        let (mut model, target) = sample_model();
        model
            .apply_block_choice(0, BlockChoice::KeepIncoming)
            .expect("choose disk first");
        model.mark_stale(Some("changed".to_owned()));
        // 新本地快照恰好等于用户当前草稿；新磁盘仍与它有一个块差异。
        let local_identity = identity("C:\\docs\\note.md", 90, 30, "local-new");
        let disk_identity = identity("C:\\docs\\note.md", 95, 40, "disk-new");
        let new_revision = DocumentRevision(8);
        let old = DiffSnapshot::shared(
            target.document_id,
            new_revision,
            local_identity,
            model.draft_text(),
        );
        let new =
            DiffSnapshot::plain("disk-one\nkeep\nnewer-two\n").with_identity(disk_identity.clone());
        let new_target = MergeTarget {
            document_id: target.document_id,
            target_path: target.target_path.clone(),
            base_revision: new_revision,
            disk_identity,
        };
        let capture = DiffCapture {
            scenario: DiffScenario::ExternalConflict,
            document_id: Some(target.document_id),
            target_path: Some(target.target_path.clone()),
            old,
            new,
            target: Some(new_target),
            oversize: None,
        };
        let outcome = compute_diff(
            &capture.old,
            &capture.new,
            &DEFAULT_DIFF_BUDGET,
            &DiffCancellation::new(),
        )
        .expect("diff");
        model
            .install_recompare(capture, outcome)
            .expect("install clean");
        assert!(!model.is_stale());
        assert!(!model.has_unsaved_draft());
        assert!(model.blocks().iter().any(|block| block.action_enabled()));
        assert!(model.can_apply_block(0));
        assert!(
            model
                .blocks()
                .iter()
                .all(|block| block.choice == Some(BlockChoice::KeepLocal))
        );
    }

    /// 只读降级捕获不生成草稿/保存能力，且已有可编辑比较遇到降级重比较时拒绝替换。
    #[test]
    fn degraded_capture_is_readonly_and_cannot_replace_editable_draft() {
        let document_id = DocumentId::new();
        let target = MergeTarget {
            document_id,
            target_path: PathBuf::from("C:\\docs\\big.md"),
            base_revision: DocumentRevision(1),
            disk_identity: identity("C:\\docs\\big.md", 90, 2, "disk"),
        };
        let old = DiffSnapshot::shared(
            document_id,
            target.base_revision,
            identity("C:\\docs\\big.md", 10, 1, "local"),
            "",
        );
        let new = DiffSnapshot::plain("").with_identity(target.disk_identity.clone());
        let capture = DiffCapture {
            scenario: DiffScenario::ExternalConflict,
            document_id: Some(document_id),
            target_path: Some(target.target_path.clone()),
            old,
            new,
            target: Some(target.clone()),
            oversize: Some(super::super::OversizeSummary {
                old_bytes: 70_000_000,
                new_bytes: 80_000_000,
                old_lines: 1,
                new_lines: 1,
                old_excerpt: "old".to_owned(),
                new_excerpt: "new".to_owned(),
                old_truncated: true,
                new_truncated: true,
            }),
        };
        let outcome = degraded_oversize_outcome(&capture).expect("degraded");
        let mut model = ConflictDiffModel::new(ConflictDiffRequest::new(
            document_id,
            target.target_path.clone(),
        ));
        model.begin_capture();
        model
            .install_initial_comparison(capture, outcome)
            .expect("install degraded");
        assert!(model.is_readonly());
        assert!(model.draft().is_none());
        assert!(!model.can_edit_draft());
        assert!(!model.can_save());
        assert_eq!(model.apply_user_text("x"), None);

        // 已有可编辑模型收到降级重比较必须拒绝并保留原草稿/比较。
        let (mut editable, target) = sample_model();
        let draft_before = editable.draft_text().to_owned();
        let old = DiffSnapshot::shared(
            target.document_id,
            target.base_revision,
            identity("C:\\docs\\note.md", 10, 1, "local"),
            "",
        );
        let new = DiffSnapshot::plain("").with_identity(target.disk_identity.clone());
        let degraded_capture = DiffCapture {
            scenario: DiffScenario::ExternalConflict,
            document_id: Some(target.document_id),
            target_path: Some(target.target_path.clone()),
            old,
            new,
            target: Some(target),
            oversize: Some(super::super::OversizeSummary {
                old_bytes: 70_000_000,
                new_bytes: 80_000_000,
                old_lines: 1,
                new_lines: 1,
                old_excerpt: String::new(),
                new_excerpt: String::new(),
                old_truncated: true,
                new_truncated: true,
            }),
        };
        let degraded_outcome =
            degraded_oversize_outcome(&degraded_capture).expect("degraded outcome");
        editable.begin_capture();
        let error = editable
            .install_recompare(degraded_capture, degraded_outcome)
            .expect_err("must reject readonly replacement");
        assert!(error.contains("保留"));
        editable.fail_capture(error);
        assert_eq!(editable.draft_text(), draft_before);
        assert!(!editable.is_readonly());
        assert!(!editable.can_save());
    }

    /// 绑定校验必须拒绝其他文档、错误磁盘身份或缺失本地身份的捕获，避免迟到任务串文档。
    #[test]
    fn comparison_validation_rejects_cross_document_and_unbound_capture() {
        let (_, target) = sample_model();
        let other_id = DocumentId::new();
        let old = DiffSnapshot::shared(
            other_id,
            target.base_revision,
            identity("C:\\docs\\note.md", 10, 1, "local"),
            "a\n",
        );
        let new = DiffSnapshot::plain("b\n").with_identity(target.disk_identity.clone());
        let capture = DiffCapture {
            scenario: DiffScenario::ExternalConflict,
            document_id: Some(other_id),
            target_path: Some(target.target_path.clone()),
            old,
            new,
            target: Some(target.clone()),
            oversize: None,
        };
        assert!(
            ConflictDiffComparison::new(capture.clone(), degraded_outcome_stub(&capture)).is_err()
        );

        // 把 target 改为其它文档，即使快照自洽也必须拒绝。
        let mut mismatched_target = target.clone();
        mismatched_target.document_id = other_id;
        let new = DiffSnapshot::plain("b\n").with_identity(mismatched_target.disk_identity.clone());
        let capture = DiffCapture {
            scenario: DiffScenario::ExternalConflict,
            document_id: Some(target.document_id),
            target_path: Some(target.target_path.clone()),
            old: DiffSnapshot::shared(
                target.document_id,
                target.base_revision,
                identity("C:\\docs\\note.md", 10, 1, "local"),
                "a\n",
            ),
            new,
            target: Some(mismatched_target),
            oversize: None,
        };
        assert!(
            ConflictDiffComparison::new(capture.clone(), degraded_outcome_stub(&capture)).is_err()
        );

        // 本地快照缺少身份时拒绝建立可写绑定。
        let no_identity = DiffSnapshot::plain("a\n");
        let new = DiffSnapshot::plain("b\n").with_identity(target.disk_identity.clone());
        let capture = DiffCapture {
            scenario: DiffScenario::ExternalConflict,
            document_id: Some(target.document_id),
            target_path: Some(target.target_path.clone()),
            old: no_identity,
            new,
            target: Some(target.clone()),
            oversize: None,
        };
        assert!(
            ConflictDiffComparison::new(capture.clone(), degraded_outcome_stub(&capture)).is_err()
        );
    }

    /// 测试辅助：为仅验证绑定的捕获生成一个结构匹配的降级输出，避免额外计算大文本差异。
    fn degraded_outcome_stub(capture: &DiffCapture) -> DiffOutcome {
        let mut oversize_capture = capture.clone();
        oversize_capture.oversize = Some(super::super::OversizeSummary {
            old_bytes: 1,
            new_bytes: 1,
            old_lines: 1,
            new_lines: 1,
            old_excerpt: "x".to_owned(),
            new_excerpt: "y".to_owned(),
            old_truncated: false,
            new_truncated: false,
        });
        degraded_oversize_outcome(&oversize_capture).expect("stub degraded")
    }

    /// 重新比较失败不能丢掉草稿或把当前快照切换成其它文档。
    #[test]
    fn failed_recompare_keeps_draft_and_capture_error() {
        let (mut model, _) = sample_model();
        model.apply_user_edit(0..0, "x").expect("edit");
        let draft = model.draft_text().to_owned();
        model.begin_capture();
        assert!(model.capture_pending());
        assert!(!model.can_edit_draft());
        model.fail_capture("读取失败".to_owned());
        assert!(!model.capture_pending());
        assert_eq!(model.capture_error(), Some("读取失败"));
        assert_eq!(model.draft_text(), draft);
        assert!(!model.can_save());
    }

    /// 块范围内容被外部绕过修改后，自动动作拒绝覆盖并降级标手改，保护用户文本。
    #[test]
    fn block_action_refuses_to_overwrite_slice_mismatch() {
        let (mut model, _) = sample_model();
        // 测试内故意破坏草稿文本但不平移块范围，模拟不可预期编辑后的防御路径。
        model.draft.as_mut().expect("draft").text = "tampered-one\nkeep\nlocal-two\n".to_owned();
        let error = model
            .apply_block_choice(0, BlockChoice::KeepIncoming)
            .expect_err("mismatch must be rejected");
        assert_eq!(error, ConflictDiffDraftError::BlockManuallyEdited);
        assert_eq!(model.draft_text(), "tampered-one\nkeep\nlocal-two\n");
        assert!(model.block(0).expect("block").manually_edited);
        assert!(!model.can_apply_block(0));
        assert!(model.can_apply_block(1));
    }

    /// 确定性 item id 对同一文档稳定、对不同文档区分；行内布局只由实际窗格宽度决定。
    #[test]
    fn deterministic_item_id_and_layout_threshold() {
        let a = DocumentId::new();
        let b = DocumentId::new();
        assert_eq!(conflict_diff_item_id(a), conflict_diff_item_id(a));
        assert_ne!(conflict_diff_item_id(a), conflict_diff_item_id(b));
        assert!(conflict_diff_uses_inline_layout(480.0));
        assert!(!conflict_diff_uses_inline_layout(760.0));
        assert!(!conflict_diff_uses_inline_layout(1024.0));
        assert!(!conflict_diff_uses_inline_layout(0.0));
    }

    /// 上下导航不循环，边界不移动活动块；直接选择越界块也不改变现有活动块。
    #[test]
    fn block_navigation_does_not_wrap_or_select_out_of_range() {
        let (mut model, _) = sample_model();
        assert_eq!(model.active_block_index(), Some(0));
        assert_eq!(model.previous_block(), None);
        assert_eq!(model.active_block_index(), Some(0));
        assert_eq!(model.next_block(), Some(1));
        assert_eq!(model.next_block(), None);
        assert_eq!(model.active_block_index(), Some(1));
        assert_eq!(model.previous_block(), Some(0));
    }

    /// 标题只用文件名；绝不拼接长目录。
    #[test]
    fn title_keeps_only_file_name() {
        let request = ConflictDiffRequest::new(
            DocumentId::new(),
            PathBuf::from("C:\\very\\long\\path\\to\\draft.md"),
        );
        let model = ConflictDiffModel::new(request);
        assert_eq!(model.title(true), "比较 · draft.md");
        assert!(!model.title(true).contains("very"));
    }

    /// 直接键入、撤销、重做与块范围平移保持一致，块动作不会覆盖已键入内容。
    #[test]
    fn user_typing_undo_redo_and_block_action_interleave_safely() {
        let (mut model, _) = sample_model();
        let original_len = model.draft_text().len();
        model.apply_user_edit(0..0, "A").expect("insert A");
        model.apply_user_edit(1..1, "B").expect("insert B");
        assert_eq!(model.draft_text(), "ABlocal-one\nkeep\nlocal-two\n");
        assert!(model.block(0).expect("block").manually_edited);
        assert!(model.can_apply_block(1));
        // 第二块动作按平移后坐标执行，不覆盖开头手写。
        model
            .apply_block_choice(1, BlockChoice::KeepBoth)
            .expect("second block");
        assert_eq!(
            model.draft_text(),
            "ABlocal-one\nkeep\nlocal-two\ndisk-two\n"
        );
        // 撤销块动作、再分别撤销两次手写；之后撤销栈为空，文本与块状态完全回到原稿。
        assert!(model.undo().is_some());
        assert_eq!(model.draft_text(), "ABlocal-one\nkeep\nlocal-two\n");
        assert!(model.undo().is_some());
        assert_eq!(model.draft_text(), "Alocal-one\nkeep\nlocal-two\n");
        assert_eq!(model.draft_text().len(), original_len + 1);
        assert!(model.undo().is_some());
        assert_eq!(model.draft_text(), "local-one\nkeep\nlocal-two\n");
        assert_eq!(model.draft_text().len(), original_len);
        assert!(!model.has_unsaved_draft());
        assert!(!model.block(0).expect("block").manually_edited);
        assert!(model.undo().is_none());
    }
}
