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

/// 每次真实正文变化分配进程内唯一令牌，使同一状态快照可 O(1) 证明未修改。
fn next_content_state() -> u64 {
    NEXT_CONTENT_STATE.fetch_add(1, Ordering::Relaxed)
}

/// 单调递增的文档版本号。
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Revision(u64);

impl Revision {
    /// 初始文档版本。
    pub const INITIAL: Self = Self(0);

    /// 从持久值恢复版本号。
    pub const fn from_u64(value: u64) -> Self {
        Self(value)
    }

    /// 返回可序列化的版本值。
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

/// 基于 transaction 起始版本的 UTF-8 字节范围替换。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TextEdit {
    range: Range<usize>,
    replacement: Arc<str>,
}

impl TextEdit {
    /// 创建一个字节范围替换。
    pub fn new(range: Range<usize>, replacement: impl Into<Arc<str>>) -> Self {
        Self {
            range,
            replacement: replacement.into(),
        }
    }

    /// 返回 transaction 起始版本中的替换范围。
    pub fn range(&self) -> &Range<usize> {
        &self.range
    }

    /// 返回替换文本。
    pub fn replacement(&self) -> &str {
        &self.replacement
    }
}

/// 一组针对同一基础版本、按起始位置升序排列的文本编辑。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Transaction {
    base_revision: Revision,
    edits: Vec<TextEdit>,
}

impl Transaction {
    /// 创建 transaction。编辑范围在应用时统一校验，避免构造后文档已变化。
    pub fn new(base_revision: Revision, edits: Vec<TextEdit>) -> Self {
        Self {
            base_revision,
            edits,
        }
    }

    /// 返回 transaction 基础版本。
    pub fn base_revision(&self) -> Revision {
        self.base_revision
    }

    /// 返回有序编辑列表。
    pub fn edits(&self) -> &[TextEdit] {
        &self.edits
    }
}

/// 不可变文档快照，可安全保留给后台解析和导出任务。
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
    /// 返回快照版本。
    pub fn revision(&self) -> Revision {
        self.revision
    }

    /// 返回 UTF-8 字节长度。
    pub fn len(&self) -> usize {
        self.source.len()
    }

    /// 判断快照是否为空。
    pub fn is_empty(&self) -> bool {
        self.source.is_empty()
    }

    /// 复制指定范围文本；编辑/文本提取必须落在 UTF-8 字符边界，不能借此放宽真实事务校验。
    pub fn text_for_range(&self, range: Range<usize>) -> Result<String, DocumentError> {
        validate_range(&self.source, &range)?;
        Ok(self.source.slice(range).to_string())
    }

    /// 读取原始字节范围，允许在 UTF-8 多字节字符内部切块，供流式保存、编码转换与
    /// 范围导出使用。Rope 的 bytes_in_range 按块复制而不物化整文；字符边界校验仍由
    /// text_for_range 与事务写入路径负责，避免把原始字节读取误当成文本编辑授权。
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

    /// 返回完整源文本。
    pub fn text(&self) -> String {
        self.source.to_string()
    }

    /// 在不物化第二份完整正文的前提下比较规范化源码内容。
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
        // 快照契约提供原始字节，固定分块流式读取可切在 UTF-8 字符内部；这里不调用
        // text_for_range，避免把文档文本边界误施加到保存/编码的字节流分块上。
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

/// 源码优先文档，负责 revision、transaction 和 undo/redo 历史。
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
    /// 默认保留的 transaction 组数。
    pub const DEFAULT_HISTORY_LIMIT: usize = 200;

    /// 从 UTF-8 文本创建文档。
    pub fn new(text: &str) -> Self {
        Self::with_history_limit(text, Self::DEFAULT_HISTORY_LIMIT)
    }

    /// 从 UTF-8 文本创建文档，并指定最大撤销组数。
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

    /// 从已规范化为 LF 的源码和格式快照恢复文档。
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

    /// 返回当前版本。
    pub fn revision(&self) -> Revision {
        self.revision
    }

    /// 安装外部协调版本时同时清空历史与输入组，禁止旧正文的分组跨会话边界。
    pub fn set_revision(&mut self, revision: Revision) {
        self.revision = revision;
        self.undo.clear();
        self.redo.clear();
        self.break_typing_group();
    }

    /// 元数据 revision 保留正文撤销项，但关闭输入组以免编码等命令夹入连续按键。
    pub fn advance_revision(&mut self) -> Result<Revision, DocumentError> {
        self.break_typing_group();
        let next_revision = self.revision.next()?;
        self.revision = next_revision;
        Ok(next_revision)
    }

    /// 返回当前不可变快照。
    pub fn snapshot(&self) -> DocumentSnapshot {
        DocumentSnapshot {
            revision: self.revision,
            source: self.source.clone(),
            content_state: self.content_state,
            structural_units: self.structural_units,
            checksum: self.checksum,
        }
    }

    /// 比较当前 Rope 与不可变快照的正文；相同状态令牌直接证明相等，长度、结构计数或
    /// 轻量校验和不同直接排除，仅在轻量指标全部相同但状态令牌不同（分支重收敛或校验碰撞）
    /// 时退回逐块精确比较。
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

    /// 比较当前 Rope 与调用方已有文本，避免为了 dirty 检查复制整篇正文。
    pub fn content_matches_text(&self, text: &str) -> bool {
        self.source.len() == text.len()
            && self.source.chunks().flat_map(str::bytes).eq(text.bytes())
    }

    /// 返回完整源文本。
    pub fn text(&self) -> String {
        self.source.to_string()
    }

    /// 返回带原 BOM 和逐行换行样式的实际保存字节。
    pub fn serialized_bytes(&self) -> Vec<u8> {
        self.source_format
            .serialized_bytes(&self.source.to_string())
    }

    /// 使用调用方已物化的当前规范化源码生成保存字节，避免长文档重复复制 Rope。
    ///
    /// 必须校验字节内容与当前 Rope 完全一致，仅比对长度与换行数可能放过同长度改写导致行尾错配。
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

    /// 返回恢复日志可持久化的源码格式快照。
    pub fn source_format(&self) -> SourceFormatSnapshot {
        self.source_format.snapshot()
    }

    /// 返回不复制逐行换行映射的格式摘要，适用于状态栏等每帧读取路径。
    pub fn source_format_summary(&self) -> SourceFormatSummary {
        self.source_format.summary()
    }

    /// 用恢复日志或编辑器历史中的格式快照替换当前格式。
    /// 复用 Rope 的 O(1) 行摘要校验换行数，避免为了格式校验复制整篇正文。
    pub fn restore_source_format(&mut self, format: SourceFormatSnapshot) -> bool {
        let newline_count = self.source.max_point().row as usize;
        let Some(format) = SourceFormat::from_normalized_with_newlines(format, newline_count)
        else {
            return false;
        };
        self.source_format = format;
        true
    }

    /// 恢复格式并作为可撤销 revision 提交。恢复日志回放仍使用
    /// [`restore_source_format`] 的无 revision 入口，避免打开阶段改变正文代次。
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

    /// 显式把所有换行规范化为目标样式，并作为可撤销的格式事务分配新 revision。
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

    /// 返回当前 UTF-8 字节长度，不物化 Rope 文本。
    pub fn len(&self) -> usize {
        self.source.len()
    }

    /// 判断当前文档是否为空。
    pub fn is_empty(&self) -> bool {
        self.source.is_empty()
    }

    /// 复用 zed_rope 的 max_point 行摘要，避免为普通编辑维护整份行范围数组。
    pub fn line_count(&self) -> u64 {
        u64::from(self.source.max_point().row).saturating_add(1)
    }

    /// 通过 Rope 的行起点偏移安全形成逻辑行范围，包含行尾换行并保留末尾空行。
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

    /// 使用 Rope 的 UTF-8 字节偏移到行列映射，行号等于偏移之前的换行数量。
    pub fn line_for_offset(&self, offset: u64) -> Option<u64> {
        let offset = usize::try_from(offset).ok()?;
        if offset > self.source.len() {
            return None;
        }
        Some(u64::from(self.source.offset_to_point(offset).row))
    }

    /// 返回按实际增删片段增量维护的结构符号数，避免每次读取都重扫整篇正文。
    pub fn structural_units(&self) -> u64 {
        self.structural_units
    }

    /// 判断当前是否可以撤销。
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    /// 判断当前是否可以重做。
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// 普通 transaction 总是结束 typing group；坐标校验和原子应用契约保持不变。
    pub fn apply_transaction(
        &mut self,
        transaction: Transaction,
    ) -> Result<DocumentSnapshot, DocumentError> {
        self.apply_transaction_with_group(transaction, None)
    }

    /// 仅把 Controller 明确标记的连续输入组入同一撤销项，普通调用仍保持独立历史。
    pub fn apply_typing_transaction(
        &mut self,
        transaction: Transaction,
        group_id: TypingGroupId,
    ) -> Result<DocumentSnapshot, DocumentError> {
        self.apply_transaction_with_group(transaction, Some(group_id))
    }

    /// 组内仅合并单一替换后的相邻插入，避免通用事务组合改变格式与坐标语义。
    /// 正文变化时更新轻量校验和与结构计数并分配新状态令牌；无实际字节变化的编辑
    /// 保留原令牌，让 dirty 快路径无需全文比较即可识别未修改状态。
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

    /// 撤销前关闭输入组，确保后续复用旧 ID 不能改写已撤销的历史边界。
    /// 逆编辑同时驱动轻量校验和与结构计数，并恢复历史记录的状态令牌，使撤销回基线可 O(1) 判净。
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

    /// 重做保留合并后的单条事务，但关闭输入组以免新按键接回旧历史。
    /// 重做恢复该历史项的提交后状态令牌，避免重复全文比较历史正文。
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

    /// 按源码坐标逆序应用编辑，并同步维护结构符号数、轻量字节校验和与 Rope。
    /// 只读取被替换片段，不扫描未编辑正文；返回值表示字节内容是否实际变化，
    /// 供调用方决定是否分配新的内容状态令牌。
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

    /// 只关闭 typing 合并窗口，不清除可撤销内容。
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

/// 仅允许一处单行替换后继续合并，避免多编辑事务或换行格式变化跨输入组传播。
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

/// 合并组首替换和后续尾部插入，保留组首逆文、格式补丁与首尾内容状态令牌供一次撤销恢复。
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
