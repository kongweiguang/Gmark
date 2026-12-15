// @author kongweiguang

//! 可复用文档差异模型与合并前领域校验。
//!
//! 本模块只处理不可变 UTF-8 快照、纯差异计算、块选择预览和共享文档事务草案，
//! 不渲染界面、不执行磁盘 IO、也不直接修改共享文档。所有合并编辑都使用基线
//! 快照上的 UTF-8 字节范围，并绑定原 revision、文档身份与文件身份；降级结果
//! 只能只读查看，不能构造合并事务，避免超预算或取消后返回可误用的部分结果。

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

pub(crate) use review::DiffDialogState;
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

/// 默认差异预算：限制输入规模、搜索距离、工作量和输出摘要，避免大文件或无界
/// 差异搜索拖垮后台线程；需要更大范围时由调用方显式调整并承担相应成本。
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

/// Myers 回溯轨迹的硬上限，保证即使调用方放大预算也不会为差异搜索分配无界内存。
const MAX_TRACE_EDIT_DISTANCE: usize = 2048;

/// 差异计算预算。字段均使用确定性计数而非墙钟时间，便于测试复现和取消/降级边界验证。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiffBudget {
    /// 单侧输入最大 UTF-8 字节数；超限直接降级，不复制或切分行。
    pub max_input_bytes_per_side: usize,
    /// 单侧最大行数；超限直接降级，避免行范围数组无界增长。
    pub max_input_lines_per_side: usize,
    /// 行与词/字符差异共享的工作量预算，按比较和回溯步数计数。
    pub max_work: u64,
    /// 单次序列差异允许的最大编辑距离；超过后降级为只读摘要。
    pub max_edit_distance: usize,
    /// 完整结果最多保留的差异块数量。
    pub max_blocks: usize,
    /// 单个修改块内两组词/中文字符 token 的总数量上限。
    pub max_inline_tokens_per_block: usize,
    /// 降级摘要最多附带的摘录条数（当前仅取首个差异位置）。
    pub max_summary_items: usize,
    /// 降级摘要每条摘录在单侧文本中最多截取的字节数。
    pub max_summary_excerpt_bytes: usize,
}

impl Default for DiffBudget {
    /// 使用保守默认值，供调用方只覆盖个别测试字段时保留其余安全边界。
    fn default() -> Self {
        DEFAULT_DIFF_BUDGET
    }
}

/// 协作式取消探针。生产环境使用 [`DiffCancellation`]，测试可注入确定性检查次数。
pub trait CancellationCheck: Send + Sync {
    /// 返回 true 时计算必须立即放弃并返回取消错误，不能返回部分或降级结果。
    fn is_cancelled(&self) -> bool;
}

/// 可克隆的原子取消标记，供后台任务与 UI 取消入口共享。
#[derive(Clone, Debug, Default)]
pub struct DiffCancellation {
    cancelled: Arc<AtomicBool>,
}

impl DiffCancellation {
    /// 创建未取消的标记；每次新建独立状态，避免任务间互相取消。
    pub fn new() -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    /// 标记取消；后续所有共享同一标记的计算都会在下一个检查点中止。
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    /// 读取取消状态；与 [`CancellationCheck`] 使用同一原子值。
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

impl CancellationCheck for DiffCancellation {
    /// 委托给原子状态，使结构体可直接作为计算取消探针使用。
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

/// 一侧不可变文本快照，连同该快照对应的共享文档修订或文件身份。
///
/// `text` 使用 `Arc<str>` 避免差异结果再次复制整份正文；文本范围都按此快照的
/// UTF-8 字节偏移解释。共享文档正文必须以 [`DiffSnapshot::shared`] 构造，外部
/// 磁盘或恢复文本至少附带读取时观察到的文件身份，供合并确认阶段复核。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffSnapshot {
    pub text: Arc<str>,
    pub document_id: Option<DocumentId>,
    pub revision: Option<DocumentRevision>,
    pub identity: Option<FileIdentity>,
}

/// 统一差异输入为规范 LF 文本：仅剥离首个 UTF-8 BOM，并把 CRLF/CR 换行归一为 LF。
///
/// 共享文档正文始终按 LF 与无 BOM 维护，原始 BOM/行尾由源格式快照在落盘时恢复；
/// 因此宿主在构造磁盘或外部快照前必须调用本函数，避免原始字节格式被误判为整篇差异，
/// 也避免把 `\r` 或 BOM 字符写入面向共享文档的合并编辑。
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
    /// 构造纯文本快照；两个文件或恢复内容比较可在随后补充文件身份。
    pub fn plain(text: impl Into<Arc<str>>) -> Self {
        Self {
            text: text.into(),
            document_id: None,
            revision: None,
            identity: None,
        }
    }

    /// 构造绑定共享文档身份的本地快照；合并事务必须能回溯到唯一的文档与修订。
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

    /// 附加读取外部文件时捕获的身份，不改写正文或其他元数据。
    pub fn with_identity(mut self, identity: FileIdentity) -> Self {
        self.identity = Some(identity);
        self
    }

    /// 附加外部文本修订，仅用于需要对比两边修订的调用方。
    pub fn with_revision(mut self, revision: DocumentRevision) -> Self {
        self.revision = Some(revision);
        self
    }
}

/// 差异计算错误；取消与内部无效范围必须显式返回，不能降级冒充成功。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffError {
    Cancelled,
    InvalidRange,
}

impl fmt::Display for DiffError {
    /// 提供稳定中文错误文本，调用方可直接记录或提示，不依赖内部调试格式。
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => formatter.write_str("差异计算已取消"),
            Self::InvalidRange => formatter.write_str("差异范围不是有效的 UTF-8 源范围"),
        }
    }
}

impl std::error::Error for DiffError {}

/// 降级原因。任一资源边界触发后都返回有界摘要与只读查看，而不是部分合并结果。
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
    /// 输出用户可理解的降级原因说明，便于界面在只读状态中解释限制来源。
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

/// 差异摘要。降级时 `change_blocks` 为 `None`，且正文不被假定为完整差异结果。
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

/// 降级只读摘要中保留的单条有界上下文；文本截断始终落在 UTF-8 字符边界。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffExcerpt {
    pub old_line: u64,
    pub new_line: u64,
    pub old_text: String,
    pub new_text: String,
    pub old_truncated: bool,
    pub new_truncated: bool,
}

/// 差异块类型：删除、纯插入或两侧行替换。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffBlockKind {
    Deleted,
    Inserted,
    Modified,
}

/// 行内词/中文字符差异片段类型；`Replace` 同时携带两侧范围，便于并排高亮。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InlineSpanKind {
    Equal,
    Delete,
    Insert,
    Replace,
}

/// 块内连续的行内差异片段；片段按块顺序覆盖整个块范围，空侧使用空范围表示。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineSpan {
    pub kind: InlineSpanKind,
    pub old_range: Range<u64>,
    pub new_range: Range<u64>,
}

/// 一个连续非相等行块；范围均为对应快照的 UTF-8 字节范围，保留原始行尾。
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

/// 完整差异结果，绑定产生范围时使用的两份不可变快照；复制只克隆 Arc 指针。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffResult {
    blocks: Vec<DiffBlock>,
    summary: DiffSummary,
    old_snapshot: DiffSnapshot,
    new_snapshot: DiffSnapshot,
}

impl DiffResult {
    /// 返回按源顺序排列的差异块，供界面定位与按块选择保留内容。
    pub fn blocks(&self) -> &[DiffBlock] {
        &self.blocks
    }

    /// 返回完整差异的统计摘要。
    pub fn summary(&self) -> &DiffSummary {
        &self.summary
    }

    /// 返回生成范围时绑定的本地基线快照；合并事务只能引用此快照的坐标。
    pub fn old_snapshot(&self) -> &DiffSnapshot {
        &self.old_snapshot
    }

    /// 返回生成范围时绑定的外部/磁盘快照。
    pub fn new_snapshot(&self) -> &DiffSnapshot {
        &self.new_snapshot
    }

    /// 无差异块即两份快照逐字节一致。
    pub fn is_identical(&self) -> bool {
        self.blocks.is_empty()
    }

    /// 从当前块索引导航到下一差异块；`None` 表示无更后块，不做隐式回绕。
    pub fn next_change(&self, current: Option<usize>) -> Option<usize> {
        let len = self.blocks.len();
        match current {
            None => (len > 0).then_some(0),
            Some(index) => index.checked_add(1).filter(|next| *next < len),
        }
    }

    /// 从当前块索引导航到上一差异块；`None` 表示无更前块，不做隐式回绕。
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

/// 超预算降级结果：只提供有界摘要、首个差异摘录和原始快照只读查看，禁止合并。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DegradedDiff {
    reason: DiffDegradeReason,
    summary: DiffSummary,
    excerpts: Vec<DiffExcerpt>,
    old_snapshot: DiffSnapshot,
    new_snapshot: DiffSnapshot,
}

impl DegradedDiff {
    /// 返回触发降级的确定性资源原因。
    pub fn reason(&self) -> DiffDegradeReason {
        self.reason
    }

    /// 返回有界统计摘要；`change_blocks` 恒为 `None`，调用方不得据此构造事务。
    pub fn summary(&self) -> &DiffSummary {
        &self.summary
    }

    /// 返回受 `max_summary_items` 与 `max_summary_excerpt_bytes` 约束的上下文摘录。
    pub fn excerpts(&self) -> &[DiffExcerpt] {
        &self.excerpts
    }

    /// 返回只读查看使用的本地快照引用。
    pub fn old_snapshot(&self) -> &DiffSnapshot {
        &self.old_snapshot
    }

    /// 返回只读查看使用的外部快照引用。
    pub fn new_snapshot(&self) -> &DiffSnapshot {
        &self.new_snapshot
    }
}

/// 差异计算输出；降级分支不暴露差异块和事务入口，从类型上保证只读。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffOutcome {
    Complete(DiffResult),
    Degraded(DegradedDiff),
}

impl DiffOutcome {
    /// 返回完整结果，降级结果返回 `None`，避免调用方误用部分差异。
    pub fn complete(&self) -> Option<&DiffResult> {
        match self {
            Self::Complete(result) => Some(result),
            Self::Degraded(_) => None,
        }
    }

    /// 返回降级结果，完整结果返回 `None`。
    pub fn degraded(&self) -> Option<&DegradedDiff> {
        match self {
            Self::Complete(_) => None,
            Self::Degraded(degraded) => Some(degraded),
        }
    }

    /// 判断是否处于只读降级态；界面据此关闭块选择与合并确认入口。
    pub fn is_readonly(&self) -> bool {
        matches!(self, Self::Degraded(_))
    }

    /// 返回本次计算绑定的本地快照，不论完整或降级均可只读引用。
    pub fn old_snapshot(&self) -> &DiffSnapshot {
        match self {
            Self::Complete(result) => result.old_snapshot(),
            Self::Degraded(degraded) => degraded.old_snapshot(),
        }
    }

    /// 返回本次计算绑定的外部快照，不论完整或降级均可只读引用。
    pub fn new_snapshot(&self) -> &DiffSnapshot {
        match self {
            Self::Complete(result) => result.new_snapshot(),
            Self::Degraded(degraded) => degraded.new_snapshot(),
        }
    }

    /// 返回完整或降级结果的统计摘要。
    pub fn summary(&self) -> &DiffSummary {
        match self {
            Self::Complete(result) => result.summary(),
            Self::Degraded(degraded) => degraded.summary(),
        }
    }
}

/// 内部中止原因；取消与降级分开处理，保证取消绝不伪装成可查看摘要。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Abort {
    Cancelled,
    Degraded(DiffDegradeReason),
    InvalidRange,
}

/// 确定性工作量与取消检查器；所有循环在消耗预算前检查取消，避免忙等或返回迟到结果。
struct Progress<'a> {
    remaining_work: u64,
    cancellation: &'a dyn CancellationCheck,
}

impl<'a> Progress<'a> {
    /// 绑定预算与取消探针；调用方需先完成一次顶层取消检查。
    fn new(max_work: u64, cancellation: &'a dyn CancellationCheck) -> Self {
        Self {
            remaining_work: max_work,
            cancellation,
        }
    }

    /// 消耗工作量并检查取消；超预算统一转为只读降级，不截断为部分差异。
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

/// 内部行条目同时保存范围和已切片文本；构造时经 `str::get` 校验边界，后续比较不再切片。
struct LineEntry<'a> {
    range: Range<usize>,
    text: &'a str,
}

/// 内部行内 token 条目同样保留已校验的范围与文本，避免比较阶段泛化失败。
struct TokenEntry<'a> {
    range: Range<usize>,
    text: &'a str,
}

/// 序列差异结果；prefix/suffix 为可复用的相等元素数，ops 仅覆盖中间部分且索引已还原到原序列。
struct SequenceDiff {
    prefix: usize,
    suffix: usize,
    ops: Vec<EditStep>,
}

/// 序列编辑步骤使用连续范围压缩长相等段，避免大文档重复行产生逐行枚举的内存开销。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditStep {
    Equal { old: usize, new: usize, len: usize },
    Delete { old: usize, len: usize },
    Insert { new: usize, len: usize },
}

/// 计算两份不可变快照的差异。取消返回错误；超预算返回只读降级摘要；只有完整结果
/// 才能进入合并预览与单事务构造。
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

/// 完整差异主流程：先检查输入规模，再切分保留行尾的行，最后计算行差异和块内词/字符差异。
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

/// 按 CR、LF、CRLF 切分并保留每行原始终止符；末尾换行不额外制造空行，空文本零行。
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

/// 统计行数而不分配行数组，供降级摘要使用；规则与 `split_lines` 保持一致。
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

/// 计算不重叠的字节级公共前后缀长度；仅用于摘要，不参与任何源码重建授权。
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

/// 构造超预算降级结果：只扫描计数和首个差异位置的截断上下文，内存不随输入增长。
fn build_degraded(
    old: &DiffSnapshot,
    new: &DiffSnapshot,
    reason: DiffDegradeReason,
    budget: &DiffBudget,
    cancellation: &dyn CancellationCheck,
) -> Result<DegradedDiff, DiffError> {
    let old_lines = count_lines_cancellable(&old.text, cancellation)?;
    let new_lines = count_lines_cancellable(&new.text, cancellation)?;
    let (equal_prefix_bytes, equal_suffix_bytes) =
        equal_prefix_suffix_bytes(&old.text, &new.text, cancellation)?;
    let summary = DiffSummary {
        old_bytes: to_u64(old.text.len()).map_err(|_| DiffError::InvalidRange)?,
        new_bytes: to_u64(new.text.len()).map_err(|_| DiffError::InvalidRange)?,
        old_lines,
        new_lines,
        equal_prefix_bytes,
        equal_suffix_bytes,
        change_blocks: None,
    };
    let mut excerpts = Vec::new();
    let identical = old.text.len() == new.text.len()
        && equal_prefix_bytes == usize_to_u64_diff(old.text.len())?;
    if budget.max_summary_items > 0 && !identical {
        let prefix = usize::try_from(equal_prefix_bytes).map_err(|_| DiffError::InvalidRange)?;
        let old_offset = prefix.min(old.text.len());
        let new_offset = prefix.min(new.text.len());
        let old_excerpt = bounded_excerpt(&old.text, old_offset, budget.max_summary_excerpt_bytes)?;
        let new_excerpt = bounded_excerpt(&new.text, new_offset, budget.max_summary_excerpt_bytes)?;
        excerpts.push(DiffExcerpt {
            old_line: line_number_at(&old.text, old_offset, cancellation)?,
            new_line: line_number_at(&new.text, new_offset, cancellation)?,
            old_text: old_excerpt.0,
            new_text: new_excerpt.0,
            old_truncated: old_excerpt.1,
            new_truncated: new_excerpt.1,
        });
    }
    Ok(DegradedDiff {
        reason,
        summary,
        excerpts,
        old_snapshot: old.clone(),
        new_snapshot: new.clone(),
    })
}

/// 把字节长度转为 u64；32/64 位平台均无损，异常平台统一报内部范围错误而不截断。
fn usize_to_u64_diff(value: usize) -> Result<u64, DiffError> {
    u64::try_from(value).map_err(|_| DiffError::InvalidRange)
}

/// 提取首个差异位置附近的有界 UTF-8 摘录；返回文本与是否截断标志。
fn bounded_excerpt(
    text: &str,
    offset: usize,
    max_bytes: usize,
) -> Result<(String, bool), DiffError> {
    if max_bytes == 0 {
        return Ok((String::new(), !text.is_empty()));
    }
    let offset = offset.min(text.len());
    let mut start = offset.saturating_sub(max_bytes / 2);
    while start > 0 && !text.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = start.saturating_add(max_bytes).min(text.len());
    while end > start && !text.is_char_boundary(end) {
        end -= 1;
    }
    let truncated = start > 0 || end < text.len();
    let excerpt = text
        .get(start..end)
        .ok_or(DiffError::InvalidRange)?
        .to_owned();
    Ok((excerpt, truncated))
}

/// 计算偏移所在的一基行号；在降级摘要里只做线性计数，不分配行数组。
fn line_number_at(
    text: &str,
    offset: usize,
    cancellation: &dyn CancellationCheck,
) -> Result<u64, DiffError> {
    let bytes = text.as_bytes();
    let clamped = offset.min(bytes.len());
    let mut line = 1u64;
    let mut index = 0usize;
    while index < clamped {
        if index.is_multiple_of(4096) && cancellation.is_cancelled() {
            return Err(DiffError::Cancelled);
        }
        match bytes[index] {
            b'\r' => {
                index += usize::from(bytes.get(index + 1) == Some(&b'\n'));
                index += 1;
                if index <= clamped {
                    line = line.saturating_add(1);
                }
            }
            b'\n' => {
                index += 1;
                if index <= clamped {
                    line = line.saturating_add(1);
                }
            }
            _ => index += 1,
        }
    }
    Ok(line)
}

/// 对序列执行带上限的 Myers 差异，先裁掉公共前后缀；返回的 ops 使用完整原索引。
fn diff_sequences(
    old_len: usize,
    new_len: usize,
    max_edit_distance: usize,
    progress: &mut Progress<'_>,
    mut equals: impl FnMut(usize, usize) -> bool,
) -> Result<SequenceDiff, Abort> {
    let min_len = old_len.min(new_len);
    let mut prefix = 0usize;
    while prefix < min_len {
        progress.tick(1)?;
        if !equals(prefix, prefix) {
            break;
        }
        prefix += 1;
    }
    let max_suffix = min_len - prefix;
    let mut suffix = 0usize;
    while suffix < max_suffix {
        progress.tick(1)?;
        let old_index = old_len - 1 - suffix;
        let new_index = new_len - 1 - suffix;
        if !equals(old_index, new_index) {
            break;
        }
        suffix += 1;
    }
    let old_mid = old_len - prefix - suffix;
    let new_mid = new_len - prefix - suffix;
    if old_mid == 0 && new_mid == 0 {
        return Ok(SequenceDiff {
            prefix,
            suffix,
            ops: Vec::new(),
        });
    }
    if old_mid == 0 {
        progress.tick(1)?;
        return Ok(SequenceDiff {
            prefix,
            suffix,
            ops: vec![EditStep::Insert {
                new: prefix,
                len: new_mid,
            }],
        });
    }
    if new_mid == 0 {
        progress.tick(1)?;
        return Ok(SequenceDiff {
            prefix,
            suffix,
            ops: vec![EditStep::Delete {
                old: prefix,
                len: old_mid,
            }],
        });
    }
    let mid_ops = myers_ops(
        old_mid,
        new_mid,
        max_edit_distance,
        progress,
        |old_index, new_index| equals(prefix + old_index, prefix + new_index),
    )?;
    let mut ops = Vec::new();
    ops.try_reserve(mid_ops.len())
        .map_err(|_| Abort::Degraded(DiffDegradeReason::WorkBudgetExceeded))?;
    for op in mid_ops {
        let shifted = match op {
            EditStep::Equal { old, new, len } => EditStep::Equal {
                old: old.saturating_add(prefix),
                new: new.saturating_add(prefix),
                len,
            },
            EditStep::Delete { old, len } => EditStep::Delete {
                old: old.saturating_add(prefix),
                len,
            },
            EditStep::Insert { new, len } => EditStep::Insert {
                new: new.saturating_add(prefix),
                len,
            },
        };
        if shifted_end_exceeds(&shifted, old_len, new_len) {
            return Err(Abort::InvalidRange);
        }
        ops.push(shifted);
    }
    Ok(SequenceDiff {
        prefix,
        suffix,
        ops,
    })
}

/// 校验压缩编辑步没有因算术错误越出原序列长度。
fn shifted_end_exceeds(op: &EditStep, old_len: usize, new_len: usize) -> bool {
    match op {
        EditStep::Equal { old, new, len } => {
            old.checked_add(*len).is_none_or(|end| end > old_len)
                || new.checked_add(*len).is_none_or(|end| end > new_len)
        }
        EditStep::Delete { old, len } => old.checked_add(*len).is_none_or(|end| end > old_len),
        EditStep::Insert { new, len } => new.checked_add(*len).is_none_or(|end| end > new_len),
    }
}

/// 有界 Myers 前向搜索与紧凑回溯。轨迹只保存每条对角线的有效值，停止距离受预算
/// 与硬上限双重约束；找不到路径返回降级原因而不是耗尽内存。
fn myers_ops(
    old_len: usize,
    new_len: usize,
    max_edit_distance: usize,
    progress: &mut Progress<'_>,
    mut equals: impl FnMut(usize, usize) -> bool,
) -> Result<Vec<EditStep>, Abort> {
    let max_possible = old_len.saturating_add(new_len);
    let configured_limit = max_edit_distance.min(max_possible);
    let limit = configured_limit.min(MAX_TRACE_EDIT_DISTANCE);
    let old_len_i = isize::try_from(old_len).map_err(|_| Abort::InvalidRange)?;
    let new_len_i = isize::try_from(new_len).map_err(|_| Abort::InvalidRange)?;
    let limit_i = isize::try_from(limit).map_err(|_| Abort::InvalidRange)?;
    let offset = limit_i + 1;
    let v_len = limit
        .checked_mul(2)
        .and_then(|value| value.checked_add(3))
        .ok_or(Abort::InvalidRange)?;
    let mut v = vec![0isize; v_len];
    let mut trace: Vec<Vec<isize>> = Vec::new();
    for distance in 0..=limit {
        progress.tick(1)?;
        let distance_i = isize::try_from(distance).map_err(|_| Abort::InvalidRange)?;
        let mut k = -distance_i;
        while k <= distance_i {
            progress.tick(1)?;
            let index = usize::try_from(offset + k).map_err(|_| Abort::InvalidRange)?;
            let left_index = index.checked_sub(1).ok_or(Abort::InvalidRange)?;
            let right_index = index.checked_add(1).ok_or(Abort::InvalidRange)?;
            let left = *v.get(left_index).ok_or(Abort::InvalidRange)?;
            let right = *v.get(right_index).ok_or(Abort::InvalidRange)?;
            let x_start = if k == -distance_i || (k != distance_i && left < right) {
                right
            } else {
                left + 1
            };
            let mut x = x_start;
            let mut y = x - k;
            while x < old_len_i && y < new_len_i && y >= 0 {
                progress.tick(1)?;
                let old_index = usize::try_from(x).map_err(|_| Abort::InvalidRange)?;
                let new_index = usize::try_from(y).map_err(|_| Abort::InvalidRange)?;
                if equals(old_index, new_index) {
                    x += 1;
                    y += 1;
                } else {
                    break;
                }
            }
            if let Some(slot) = v.get_mut(index) {
                *slot = x;
            } else {
                return Err(Abort::InvalidRange);
            }
            if x >= old_len_i && y >= new_len_i {
                return backtrack(&trace, distance, old_len, new_len, progress);
            }
            k += 2;
        }
        let mut row = Vec::new();
        row.try_reserve(distance + 1)
            .map_err(|_| Abort::Degraded(DiffDegradeReason::WorkBudgetExceeded))?;
        let mut kk = -distance_i;
        while kk <= distance_i {
            let index = usize::try_from(offset + kk).map_err(|_| Abort::InvalidRange)?;
            row.push(*v.get(index).ok_or(Abort::InvalidRange)?);
            kk += 2;
        }
        trace.push(row);
    }
    Err(Abort::Degraded(DiffDegradeReason::EditDistanceExceeded))
}

/// 从紧凑 Myers 轨迹回溯并压缩相等对角线；全程使用 checked 索引转换，不使用无保护索引。
fn backtrack(
    trace: &[Vec<isize>],
    found_distance: usize,
    old_len: usize,
    new_len: usize,
    progress: &mut Progress<'_>,
) -> Result<Vec<EditStep>, Abort> {
    let mut x = isize::try_from(old_len).map_err(|_| Abort::InvalidRange)?;
    let mut y = isize::try_from(new_len).map_err(|_| Abort::InvalidRange)?;
    let mut ops = Vec::new();
    for distance in (1..=found_distance).rev() {
        progress.tick(1)?;
        let previous_distance = distance - 1;
        let row = trace.get(previous_distance).ok_or(Abort::InvalidRange)?;
        let distance_i = isize::try_from(distance).map_err(|_| Abort::InvalidRange)?;
        let k = x - y;
        let previous_k = if k == -distance_i
            || (k != distance_i
                && trace_value(row, previous_distance, k - 1)?
                    < trace_value(row, previous_distance, k + 1)?)
        {
            k + 1
        } else {
            k - 1
        };
        let previous_x = trace_value(row, previous_distance, previous_k)?;
        let previous_y = previous_x - previous_k;
        let equal_steps = (x - previous_x).min(y - previous_y);
        if equal_steps > 0 {
            x -= equal_steps;
            y -= equal_steps;
            let old_start = usize::try_from(x).map_err(|_| Abort::InvalidRange)?;
            let new_start = usize::try_from(y).map_err(|_| Abort::InvalidRange)?;
            let len = usize::try_from(equal_steps).map_err(|_| Abort::InvalidRange)?;
            ops.push(EditStep::Equal {
                old: old_start,
                new: new_start,
                len,
            });
        }
        if x == previous_x {
            y -= 1;
            let new_index = usize::try_from(y).map_err(|_| Abort::InvalidRange)?;
            ops.push(EditStep::Insert {
                new: new_index,
                len: 1,
            });
        } else {
            x -= 1;
            let old_index = usize::try_from(x).map_err(|_| Abort::InvalidRange)?;
            ops.push(EditStep::Delete {
                old: old_index,
                len: 1,
            });
        }
        if x != previous_x || y != previous_y {
            return Err(Abort::InvalidRange);
        }
    }
    if x != 0 || y != 0 {
        if x != y || x < 0 {
            return Err(Abort::InvalidRange);
        }
        let len = usize::try_from(x).map_err(|_| Abort::InvalidRange)?;
        ops.push(EditStep::Equal {
            old: 0,
            new: 0,
            len,
        });
    }
    ops.reverse();
    Ok(ops)
}

/// 读取紧凑轨迹中距离 `distance` 的对角线 `k` 值；Parity/范围校验失败说明内部范围损坏。
fn trace_value(row: &[isize], distance: usize, k: isize) -> Result<isize, Abort> {
    let distance_i = isize::try_from(distance).map_err(|_| Abort::InvalidRange)?;
    let shifted = k.checked_add(distance_i).ok_or(Abort::InvalidRange)?;
    if shifted < 0 || shifted % 2 != 0 {
        return Err(Abort::InvalidRange);
    }
    let index = usize::try_from(shifted / 2).map_err(|_| Abort::InvalidRange)?;
    row.get(index).copied().ok_or(Abort::InvalidRange)
}

/// 按行编辑步生成差异块，并为每个块计算连续范围与行内高亮；块数受预算上限约束。
fn build_blocks(
    old: &DiffSnapshot,
    new: &DiffSnapshot,
    old_lines: &[LineEntry<'_>],
    new_lines: &[LineEntry<'_>],
    line_diff: &SequenceDiff,
    budget: &DiffBudget,
    progress: &mut Progress<'_>,
) -> Result<Vec<DiffBlock>, Abort> {
    let mut blocks = Vec::new();
    let mut old_cursor = line_diff.prefix;
    let mut new_cursor = line_diff.prefix;
    let mut pending: Option<(usize, usize)> = None;
    for op in &line_diff.ops {
        match *op {
            EditStep::Equal {
                old: old_index,
                new: new_index,
                len,
            } => {
                if old_index != old_cursor || new_index != new_cursor {
                    return Err(Abort::InvalidRange);
                }
                if let Some((old_start, new_start)) = pending.take() {
                    blocks.push(build_block(
                        old,
                        new,
                        old_lines,
                        new_lines,
                        old_start,
                        old_cursor,
                        new_start,
                        new_cursor,
                        blocks.len(),
                        budget,
                        progress,
                    )?);
                }
                old_cursor = old_cursor.checked_add(len).ok_or(Abort::InvalidRange)?;
                new_cursor = new_cursor.checked_add(len).ok_or(Abort::InvalidRange)?;
            }
            EditStep::Delete {
                old: old_index,
                len,
            } => {
                if old_index != old_cursor {
                    return Err(Abort::InvalidRange);
                }
                if pending.is_none() {
                    pending = Some((old_cursor, new_cursor));
                }
                old_cursor = old_cursor.checked_add(len).ok_or(Abort::InvalidRange)?;
            }
            EditStep::Insert {
                new: new_index,
                len,
            } => {
                if new_index != new_cursor {
                    return Err(Abort::InvalidRange);
                }
                if pending.is_none() {
                    pending = Some((old_cursor, new_cursor));
                }
                new_cursor = new_cursor.checked_add(len).ok_or(Abort::InvalidRange)?;
            }
        }
    }
    if let Some((old_start, new_start)) = pending.take() {
        blocks.push(build_block(
            old,
            new,
            old_lines,
            new_lines,
            old_start,
            old_cursor,
            new_start,
            new_cursor,
            blocks.len(),
            budget,
            progress,
        )?);
    }
    if old_cursor != old_lines.len().saturating_sub(line_diff.suffix)
        || new_cursor != new_lines.len().saturating_sub(line_diff.suffix)
    {
        return Err(Abort::InvalidRange);
    }
    Ok(blocks)
}

/// 由一段连续行变更构造公开差异块，块范围保留原始字节与行尾并附带行内片段。
#[allow(clippy::too_many_arguments)]
fn build_block(
    old: &DiffSnapshot,
    new: &DiffSnapshot,
    old_lines: &[LineEntry<'_>],
    new_lines: &[LineEntry<'_>],
    old_start: usize,
    old_end: usize,
    new_start: usize,
    new_end: usize,
    index: usize,
    budget: &DiffBudget,
    progress: &mut Progress<'_>,
) -> Result<DiffBlock, Abort> {
    if index >= budget.max_blocks {
        return Err(Abort::Degraded(DiffDegradeReason::TooManyBlocks));
    }
    let old_range = line_byte_range(old_lines, old_start, old_end, old.text.len())?;
    let new_range = line_byte_range(new_lines, new_start, new_end, new.text.len())?;
    let kind = if old_start == old_end {
        DiffBlockKind::Inserted
    } else if new_start == new_end {
        DiffBlockKind::Deleted
    } else {
        DiffBlockKind::Modified
    };
    let old_range = byte_range_to_u64(&old_range)?;
    let new_range = byte_range_to_u64(&new_range)?;
    let inline = build_inline_spans(
        &old.text, &new.text, &old_range, &new_range, kind, budget, progress,
    )?;
    Ok(DiffBlock {
        index,
        kind,
        old_range,
        new_range,
        old_lines: old_start..old_end,
        new_lines: new_start..new_end,
        inline,
    })
}

/// 将行索引范围映射为字节范围；空范围落在相邻行边界或文本末尾，供纯插入/删除定位。
fn line_byte_range(
    lines: &[LineEntry<'_>],
    start: usize,
    end: usize,
    text_len: usize,
) -> Result<Range<usize>, Abort> {
    if start > end {
        return Err(Abort::InvalidRange);
    }
    if start == end {
        let offset = match lines.get(start) {
            Some(line) => line.range.start,
            None if start == lines.len() => text_len,
            None => return Err(Abort::InvalidRange),
        };
        return Ok(offset..offset);
    }
    let first = lines.get(start).ok_or(Abort::InvalidRange)?;
    let last = lines.get(end - 1).ok_or(Abort::InvalidRange)?;
    Ok(first.range.start..last.range.end)
}

/// 将已验证的 usize 范围转换为公开 u64 UTF-8 字节范围。
fn byte_range_to_u64(range: &Range<usize>) -> Result<Range<u64>, Abort> {
    Ok(to_u64(range.start)?..to_u64(range.end)?)
}

/// usize 转 u64 的 checked 包装，避免极少数平台上的截断改变源码坐标。
fn to_u64(value: usize) -> Result<u64, Abort> {
    u64::try_from(value).map_err(|_| Abort::InvalidRange)
}

/// 计算块内词/中文字符差异；纯插入删除直接单片段，修改块按 token 序列做有界差异。
fn build_inline_spans(
    old_text: &str,
    new_text: &str,
    old_range: &Range<u64>,
    new_range: &Range<u64>,
    kind: DiffBlockKind,
    budget: &DiffBudget,
    progress: &mut Progress<'_>,
) -> Result<Vec<InlineSpan>, Abort> {
    match kind {
        DiffBlockKind::Deleted => Ok(vec![InlineSpan {
            kind: InlineSpanKind::Delete,
            old_range: old_range.clone(),
            new_range: new_range.start..new_range.start,
        }]),
        DiffBlockKind::Inserted => Ok(vec![InlineSpan {
            kind: InlineSpanKind::Insert,
            old_range: old_range.start..old_range.start,
            new_range: new_range.clone(),
        }]),
        DiffBlockKind::Modified => {
            let old_start = usize::try_from(old_range.start).map_err(|_| Abort::InvalidRange)?;
            let old_end = usize::try_from(old_range.end).map_err(|_| Abort::InvalidRange)?;
            let new_start = usize::try_from(new_range.start).map_err(|_| Abort::InvalidRange)?;
            let new_end = usize::try_from(new_range.end).map_err(|_| Abort::InvalidRange)?;
            let old_tokens = tokenize(
                old_text,
                old_start,
                old_end,
                budget.max_inline_tokens_per_block,
                progress,
            )?;
            let remaining_tokens = budget
                .max_inline_tokens_per_block
                .saturating_sub(old_tokens.len());
            let new_tokens = tokenize(new_text, new_start, new_end, remaining_tokens, progress)?;
            let token_diff = diff_sequences(
                old_tokens.len(),
                new_tokens.len(),
                budget.max_edit_distance,
                progress,
                |old_index, new_index| {
                    old_tokens
                        .get(old_index)
                        .zip(new_tokens.get(new_index))
                        .is_some_and(|(old_token, new_token)| old_token.text == new_token.text)
                },
            )?;
            assemble_inline_spans(
                old_tokens.as_slice(),
                new_tokens.as_slice(),
                &token_diff,
                old_start,
                old_end,
                new_start,
                new_end,
            )
        }
    }
}

/// 词/中文 token 化：拉丁词连续成词，CJK 与标点逐字符，换行序列单独成 token，
/// 既保留英文词级高亮，也保证中文按字符粒度而不是整句粒度比较。
fn tokenize<'a>(
    text: &'a str,
    start: usize,
    end: usize,
    max_tokens: usize,
    progress: &mut Progress<'_>,
) -> Result<Vec<TokenEntry<'a>>, Abort> {
    let slice = text.get(start..end).ok_or(Abort::InvalidRange)?;
    let mut tokens = Vec::new();
    let bytes = slice.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        progress.tick(1)?;
        let rest = slice.get(index..).ok_or(Abort::InvalidRange)?;
        let Some(character) = rest.chars().next() else {
            return Err(Abort::InvalidRange);
        };
        let char_len = character.len_utf8();
        let token_end = if character == '\r' {
            if bytes.get(index + 1) == Some(&b'\n') {
                index + 2
            } else {
                index + 1
            }
        } else if character == '\n' {
            index + 1
        } else if is_cjk(character) {
            index + char_len
        } else if is_word_character(character) {
            let mut cursor = index + char_len;
            while cursor < bytes.len() {
                let tail = slice.get(cursor..).ok_or(Abort::InvalidRange)?;
                let Some(next_character) = tail.chars().next() else {
                    break;
                };
                if is_word_character(next_character) && !is_cjk(next_character) {
                    progress.tick(1)?;
                    cursor += next_character.len_utf8();
                } else {
                    break;
                }
            }
            cursor
        } else if character.is_whitespace() {
            let mut cursor = index + char_len;
            while cursor < bytes.len() {
                let tail = slice.get(cursor..).ok_or(Abort::InvalidRange)?;
                let Some(next_character) = tail.chars().next() else {
                    break;
                };
                if next_character != '\r'
                    && next_character != '\n'
                    && next_character.is_whitespace()
                    && !is_cjk(next_character)
                {
                    progress.tick(1)?;
                    cursor += next_character.len_utf8();
                } else {
                    break;
                }
            }
            cursor
        } else {
            index + char_len
        };
        if tokens.len() >= max_tokens {
            return Err(Abort::Degraded(DiffDegradeReason::InlineTokensExceeded));
        }
        let token_slice = slice.get(index..token_end).ok_or(Abort::InvalidRange)?;
        tokens.push(TokenEntry {
            range: start + index..start + token_end,
            text: token_slice,
        });
        index = token_end;
    }
    Ok(tokens)
}

/// 判断字符是否属于需要逐字符高亮的中日韩文字或全角标点范围。
fn is_cjk(character: char) -> bool {
    matches!(
        character as u32,
        0x2E80..=0x2EFF
            | 0x2F00..=0x2FDF
            | 0x3040..=0x30FF
            | 0x3100..=0x312F
            | 0x3190..=0x31FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xA960..=0xA97F
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0xFE30..=0xFE4F
            | 0xFF00..=0xFFEF
            | 0x20000..=0x2FA1F
            | 0x30000..=0x3134F
    )
}

/// 判断字符是否可并入拉丁/Unicode 词 token；下划线保留在标识符词中，连字符作标点。
fn is_word_character(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

/// 把 token 编辑步转换为连续覆盖块范围的行内片段；空侧范围落在运行游标处。
fn assemble_inline_spans(
    old_tokens: &[TokenEntry<'_>],
    new_tokens: &[TokenEntry<'_>],
    diff: &SequenceDiff,
    old_start: usize,
    old_end: usize,
    new_start: usize,
    new_end: usize,
) -> Result<Vec<InlineSpan>, Abort> {
    let mut spans: Vec<InlineSpan> = Vec::new();
    let mut old_cursor = old_start;
    let mut new_cursor = new_start;
    if diff.prefix > 0 {
        let old_prefix_end = old_tokens
            .get(diff.prefix - 1)
            .ok_or(Abort::InvalidRange)?
            .range
            .end;
        let new_prefix_end = new_tokens
            .get(diff.prefix - 1)
            .ok_or(Abort::InvalidRange)?
            .range
            .end;
        let old_first = old_tokens.first().ok_or(Abort::InvalidRange)?;
        let new_first = new_tokens.first().ok_or(Abort::InvalidRange)?;
        if old_first.range.start != old_cursor || new_first.range.start != new_cursor {
            return Err(Abort::InvalidRange);
        }
        push_inline_span(
            &mut spans,
            InlineSpanKind::Equal,
            byte_range_to_u64(&(old_cursor..old_prefix_end))?,
            byte_range_to_u64(&(new_cursor..new_prefix_end))?,
        );
        old_cursor = old_prefix_end;
        new_cursor = new_prefix_end;
    }
    let mut pending_change: Option<(usize, usize, usize, usize)> = None;
    for op in &diff.ops {
        match *op {
            EditStep::Equal { old, new, len } => {
                flush_inline_change(&mut spans, &mut pending_change)?;
                let old_first = old_tokens.get(old).ok_or(Abort::InvalidRange)?;
                let new_first = new_tokens.get(new).ok_or(Abort::InvalidRange)?;
                if old_first.range.start != old_cursor || new_first.range.start != new_cursor {
                    return Err(Abort::InvalidRange);
                }
                let old_last = old_tokens
                    .get(
                        old.checked_add(len)
                            .and_then(|value| value.checked_sub(1))
                            .ok_or(Abort::InvalidRange)?,
                    )
                    .ok_or(Abort::InvalidRange)?;
                let new_last = new_tokens
                    .get(
                        new.checked_add(len)
                            .and_then(|value| value.checked_sub(1))
                            .ok_or(Abort::InvalidRange)?,
                    )
                    .ok_or(Abort::InvalidRange)?;
                push_inline_span(
                    &mut spans,
                    InlineSpanKind::Equal,
                    byte_range_to_u64(&(old_cursor..old_last.range.end))?,
                    byte_range_to_u64(&(new_cursor..new_last.range.end))?,
                );
                old_cursor = old_last.range.end;
                new_cursor = new_last.range.end;
            }
            EditStep::Delete { old, len } => {
                let first = old_tokens.get(old).ok_or(Abort::InvalidRange)?;
                if first.range.start != old_cursor {
                    return Err(Abort::InvalidRange);
                }
                let last_index = old
                    .checked_add(len)
                    .and_then(|value| value.checked_sub(1))
                    .ok_or(Abort::InvalidRange)?;
                let last = old_tokens.get(last_index).ok_or(Abort::InvalidRange)?;
                let end = last.range.end;
                let pending =
                    pending_change.get_or_insert((old_cursor, old_cursor, new_cursor, new_cursor));
                pending.1 = end;
                old_cursor = end;
            }
            EditStep::Insert { new, len } => {
                let first = new_tokens.get(new).ok_or(Abort::InvalidRange)?;
                if first.range.start != new_cursor {
                    return Err(Abort::InvalidRange);
                }
                let last_index = new
                    .checked_add(len)
                    .and_then(|value| value.checked_sub(1))
                    .ok_or(Abort::InvalidRange)?;
                let last = new_tokens.get(last_index).ok_or(Abort::InvalidRange)?;
                let end = last.range.end;
                let pending =
                    pending_change.get_or_insert((old_cursor, old_cursor, new_cursor, new_cursor));
                pending.3 = end;
                new_cursor = end;
            }
        }
    }
    flush_inline_change(&mut spans, &mut pending_change)?;
    if diff.suffix > 0 {
        let old_suffix_index = old_tokens
            .len()
            .checked_sub(diff.suffix)
            .ok_or(Abort::InvalidRange)?;
        let new_suffix_index = new_tokens
            .len()
            .checked_sub(diff.suffix)
            .ok_or(Abort::InvalidRange)?;
        let old_first = old_tokens
            .get(old_suffix_index)
            .ok_or(Abort::InvalidRange)?;
        let new_first = new_tokens
            .get(new_suffix_index)
            .ok_or(Abort::InvalidRange)?;
        if old_first.range.start != old_cursor || new_first.range.start != new_cursor {
            return Err(Abort::InvalidRange);
        }
        push_inline_span(
            &mut spans,
            InlineSpanKind::Equal,
            byte_range_to_u64(&(old_cursor..old_end))?,
            byte_range_to_u64(&(new_cursor..new_end))?,
        );
        old_cursor = old_end;
        new_cursor = new_end;
    }
    if old_cursor != old_end || new_cursor != new_end {
        return Err(Abort::InvalidRange);
    }
    Ok(spans)
}

/// 将当前非相等 token 运行合并为一个片段；两侧都有内容为 Replace，单侧为删除或插入。
fn flush_inline_change(
    spans: &mut Vec<InlineSpan>,
    pending: &mut Option<(usize, usize, usize, usize)>,
) -> Result<(), Abort> {
    let Some((old_start, old_end, new_start, new_end)) = pending.take() else {
        return Ok(());
    };
    let kind = if old_start == old_end && new_start == new_end {
        return Ok(());
    } else if old_start == old_end {
        InlineSpanKind::Insert
    } else if new_start == new_end {
        InlineSpanKind::Delete
    } else {
        InlineSpanKind::Replace
    };
    push_inline_span(
        spans,
        kind,
        byte_range_to_u64(&(old_start..old_end))?,
        byte_range_to_u64(&(new_start..new_end))?,
    );
    Ok(())
}

/// 追加行内片段并合并相邻同类型片段，保持片段顺序覆盖且减少界面绘制节点。
fn push_inline_span(
    spans: &mut Vec<InlineSpan>,
    kind: InlineSpanKind,
    old_range: Range<u64>,
    new_range: Range<u64>,
) {
    if old_range.is_empty() && new_range.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.kind == kind
        && last.old_range.end == old_range.start
        && last.new_range.end == new_range.start
    {
        last.old_range.end = old_range.end;
        last.new_range.end = new_range.end;
        return;
    }
    spans.push(InlineSpan {
        kind,
        old_range,
        new_range,
    });
}

/// 按差异块选择保留内容：左侧本地、右侧传入，或两侧按原字节顺序追加。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BlockChoice {
    KeepLocal,
    KeepIncoming,
    KeepBoth,
}

/// 合并错误。目标变化会携带具体字段变化集合并使旧确认失效，调用方必须刷新后重试。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MergeError {
    ReadOnlyDiff,
    ChoiceCountMismatch {
        expected: usize,
        actual: usize,
    },
    LocalDocumentMismatch,
    LocalRevisionMismatch,
    SnapshotIdentityMissing,
    IncomingIdentityMismatch,
    TargetChanged(TargetChanges),
    ReconfirmationRequired,
    InvalidAppliedRevision,
    UnexpectedAppliedRevision {
        expected: DocumentRevision,
        actual: DocumentRevision,
    },
    NoChangesToApply,
    AlreadyApplied,
    NoMergeTarget,
    UnsafeMerge(&'static str),
    CapacityExceeded,
    PreviewPending,
    PreviewCancelled,
}

/// 将计算层错误映射为内部中止原因，保持取消与超预算降级在两条路径上语义一致。
fn map_diff_error(error: DiffError) -> Abort {
    match error {
        DiffError::Cancelled => Abort::Cancelled,
        DiffError::InvalidRange => Abort::InvalidRange,
    }
}

impl fmt::Display for MergeError {
    /// 输出具体的拒绝原因，便于界面区分只读、快照失效和二次变化并给出恢复动作。
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReadOnlyDiff => formatter.write_str("差异已降级为只读摘要，不能生成合并事务"),
            Self::ChoiceCountMismatch { expected, actual } => write!(
                formatter,
                "块选择数量不匹配：期望 {expected} 个，实际 {actual} 个"
            ),
            Self::LocalDocumentMismatch => formatter.write_str("本地快照未绑定到目标文档"),
            Self::LocalRevisionMismatch => formatter.write_str("本地快照修订与合并基线不一致"),
            Self::SnapshotIdentityMissing => formatter.write_str("本地快照缺少文件身份"),
            Self::IncomingIdentityMismatch => formatter.write_str("外部快照身份与磁盘身份不一致"),
            Self::TargetChanged(changes) => {
                write!(formatter, "合并目标已变化，需要刷新并重新确认：{changes:?}")
            }
            Self::ReconfirmationRequired => {
                formatter.write_str("目标变化后旧确认已失效，需要重新确认")
            }
            Self::InvalidAppliedRevision => formatter.write_str("应用后的本地修订溢出"),
            Self::UnexpectedAppliedRevision { expected, actual } => write!(
                formatter,
                "应用后的本地修订不匹配：期望 {expected:?}，实际 {actual:?}"
            ),
            Self::NoChangesToApply => formatter.write_str("当前选择未产生任何本地修改"),
            Self::AlreadyApplied => formatter.write_str("合并事务已应用，不能重复应用"),
            Self::NoMergeTarget => formatter.write_str("当前差异对比没有可写回的共享文档目标"),
            Self::UnsafeMerge(reason) => write!(formatter, "保守合并校验失败：{reason}"),
            Self::CapacityExceeded => formatter.write_str("合并预览超出可用内存"),
            Self::PreviewPending => formatter.write_str("合并预览尚未就绪，请稍候"),
            Self::PreviewCancelled => formatter.write_str("合并预览已取消"),
        }
    }
}

impl std::error::Error for MergeError {}

/// 合并目标绑定：文档身份、路径、基线本地修订以及读取外部内容时的磁盘身份。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeTarget {
    pub document_id: DocumentId,
    pub target_path: PathBuf,
    pub base_revision: DocumentRevision,
    pub disk_identity: FileIdentity,
}

/// 确认或落盘前重新观察到的目标状态；磁盘缺失用 `None` 表示并触发身份变化。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetObservation {
    pub document_id: DocumentId,
    pub target_path: PathBuf,
    pub local_revision: DocumentRevision,
    pub disk_identity: Option<FileIdentity>,
}

/// 目标变化的细分标志，方便界面精确提示哪一项需要刷新或重新确认。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TargetChanges {
    pub document_changed: bool,
    pub path_changed: bool,
    pub revision_changed: bool,
    pub disk_identity_changed: bool,
}

impl TargetChanges {
    /// 任一字段变化即需要重新确认。
    pub fn any(self) -> bool {
        self.document_changed
            || self.path_changed
            || self.revision_changed
            || self.disk_identity_changed
    }

    /// 目标完全未变时返回 true，供调用方断言字段语义。
    pub fn unchanged(self) -> bool {
        !self.any()
    }
}

impl MergeTarget {
    /// 对比当前观察与期望修订，分别报告文档、路径、本地修订和磁盘身份变化。
    pub fn detect_changes(
        &self,
        expected_local_revision: DocumentRevision,
        observation: &TargetObservation,
    ) -> TargetChanges {
        TargetChanges {
            document_changed: observation.document_id != self.document_id,
            path_changed: observation.target_path != self.target_path,
            revision_changed: observation.local_revision != expected_local_revision,
            disk_identity_changed: observation.disk_identity.as_ref() != Some(&self.disk_identity),
        }
    }
}

/// 合并预览与最小源编辑；构建时验证应用这些编辑能逐字节还原预览，绝不重写未编辑区。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeDraft {
    pub merged_text: String,
    pub edits: Vec<SourceEdit>,
}

impl MergeDraft {
    /// 判断当前选择是否保持本地原文、无写回编辑。
    pub fn is_noop(&self) -> bool {
        self.edits.is_empty()
    }

    /// 以指定基线修订生成单个共享文档事务；编辑范围来自不可变快照 UTF-8 坐标。
    pub fn transaction(&self, base_revision: DocumentRevision) -> Transaction {
        Transaction::new(base_revision, self.edits.clone())
    }

    /// 生成与事务对应的 `DocumentMutationMap`，供各视图按原有契约重定位选区。
    pub fn mutation_map(&self, base_revision: DocumentRevision) -> DocumentMutationMap {
        DocumentMutationMap::from_transaction(&self.transaction(base_revision))
    }
}

/// 依据完整差异与逐块选择生成预览草稿；降级结果无完整块，因此不能调用此入口。
pub fn build_merge_draft(
    result: &DiffResult,
    choices: &[BlockChoice],
) -> Result<MergeDraft, MergeError> {
    build_merge_draft_inner(result, choices, None)
}

/// 可取消的后台合并预览构建；每次块选择变化都应取消旧任务，避免迟到预览覆盖新选择。
pub fn build_merge_draft_cancellable(
    result: &DiffResult,
    choices: &[BlockChoice],
    cancellation: &dyn CancellationCheck,
) -> Result<MergeDraft, MergeError> {
    build_merge_draft_inner(result, choices, Some(cancellation))
}

/// 合并预览内部实现；取消只在块边界和重放编辑边界检查，保证内存有界且及时停止。
fn build_merge_draft_inner(
    result: &DiffResult,
    choices: &[BlockChoice],
    cancellation: Option<&dyn CancellationCheck>,
) -> Result<MergeDraft, MergeError> {
    check_preview_cancelled(cancellation)?;
    let blocks = result.blocks();
    if choices.len() != blocks.len() {
        return Err(MergeError::ChoiceCountMismatch {
            expected: blocks.len(),
            actual: choices.len(),
        });
    }
    let old_text: &str = &result.old_snapshot().text;
    let new_text: &str = &result.new_snapshot().text;
    let mut merged = String::new();
    let mut edits = Vec::new();
    let mut old_cursor = 0usize;
    let mut new_cursor = 0usize;
    for (block, choice) in blocks.iter().zip(choices.iter().copied()) {
        check_preview_cancelled(cancellation)?;
        let old_start = usize::try_from(block.old_range.start)
            .map_err(|_| MergeError::UnsafeMerge("旧范围溢出"))?;
        let old_end = usize::try_from(block.old_range.end)
            .map_err(|_| MergeError::UnsafeMerge("旧范围溢出"))?;
        let new_start = usize::try_from(block.new_range.start)
            .map_err(|_| MergeError::UnsafeMerge("新范围溢出"))?;
        let new_end = usize::try_from(block.new_range.end)
            .map_err(|_| MergeError::UnsafeMerge("新范围溢出"))?;
        if old_start < old_cursor
            || new_start < new_cursor
            || old_end < old_start
            || new_end < new_start
        {
            return Err(MergeError::UnsafeMerge("块范围交叠或倒序"));
        }
        let equal_old = old_text
            .get(old_cursor..old_start)
            .ok_or(MergeError::UnsafeMerge("旧相等区不是有效 UTF-8 范围"))?;
        let equal_new = new_text
            .get(new_cursor..new_start)
            .ok_or(MergeError::UnsafeMerge("新相等区不是有效 UTF-8 范围"))?;
        if equal_old != equal_new {
            return Err(MergeError::UnsafeMerge("未编辑区两侧不一致"));
        }
        push_str_checked(&mut merged, equal_old)?;
        let old_piece = old_text
            .get(old_start..old_end)
            .ok_or(MergeError::UnsafeMerge("旧块不是有效 UTF-8 范围"))?;
        let new_piece = new_text
            .get(new_start..new_end)
            .ok_or(MergeError::UnsafeMerge("新块不是有效 UTF-8 范围"))?;
        match choice {
            BlockChoice::KeepLocal => {
                push_str_checked(&mut merged, old_piece)?;
            }
            BlockChoice::KeepIncoming => {
                push_str_checked(&mut merged, new_piece)?;
                if new_piece != old_piece {
                    edits.push(SourceEdit::new(block.old_range.clone(), new_piece));
                }
            }
            BlockChoice::KeepBoth => {
                push_str_checked(&mut merged, old_piece)?;
                push_str_checked(&mut merged, new_piece)?;
                let mut combined = String::new();
                push_str_checked(&mut combined, old_piece)?;
                push_str_checked(&mut combined, new_piece)?;
                if combined != old_piece {
                    edits.push(SourceEdit::new(block.old_range.clone(), combined));
                }
            }
        }
        old_cursor = old_end;
        new_cursor = new_end;
    }
    let tail_old = old_text
        .get(old_cursor..)
        .ok_or(MergeError::UnsafeMerge("旧尾部不是有效 UTF-8 范围"))?;
    let tail_new = new_text
        .get(new_cursor..)
        .ok_or(MergeError::UnsafeMerge("新尾部不是有效 UTF-8 范围"))?;
    if tail_old != tail_new {
        return Err(MergeError::UnsafeMerge("未编辑尾部两侧不一致"));
    }
    push_str_checked(&mut merged, tail_old)?;
    verify_conservative_edits(old_text, &edits, &merged, cancellation)?;
    Ok(MergeDraft {
        merged_text: merged,
        edits,
    })
}

/// 在预览构建中响应取消标记；取消不返回部分预览，也不伪装成普通无效范围。
fn check_preview_cancelled(cancellation: Option<&dyn CancellationCheck>) -> Result<(), MergeError> {
    if let Some(cancellation) = cancellation
        && cancellation.is_cancelled()
    {
        return Err(MergeError::PreviewCancelled);
    }
    Ok(())
}

/// 向字符串追加片段并显式报告容量失败，避免合并预览放大时静默溢出或中止进程。
fn push_str_checked(output: &mut String, text: &str) -> Result<(), MergeError> {
    output
        .try_reserve(text.len())
        .map_err(|_| MergeError::CapacityExceeded)?;
    output.push_str(text);
    Ok(())
}

/// 独立重放最小编辑并与预览比对；任何范围/顺序/结果不一致都按保守回退拒绝。
fn verify_conservative_edits(
    old_text: &str,
    edits: &[SourceEdit],
    merged_text: &str,
    cancellation: Option<&dyn CancellationCheck>,
) -> Result<(), MergeError> {
    let mut output = String::new();
    let mut cursor = 0usize;
    for edit in edits {
        check_preview_cancelled(cancellation)?;
        let start = usize::try_from(edit.range.start)
            .map_err(|_| MergeError::UnsafeMerge("编辑起点溢出"))?;
        let end =
            usize::try_from(edit.range.end).map_err(|_| MergeError::UnsafeMerge("编辑终点溢出"))?;
        if start < cursor || end < start || end > old_text.len() {
            return Err(MergeError::UnsafeMerge("编辑范围交叠或越界"));
        }
        if !old_text.is_char_boundary(start) || !old_text.is_char_boundary(end) {
            return Err(MergeError::UnsafeMerge("编辑范围不在 UTF-8 边界"));
        }
        let unchanged = old_text
            .get(cursor..start)
            .ok_or(MergeError::UnsafeMerge("未编辑区范围失效"))?;
        push_str_checked(&mut output, unchanged)?;
        push_str_checked(&mut output, &edit.replacement)?;
        cursor = end;
    }
    let tail = old_text
        .get(cursor..)
        .ok_or(MergeError::UnsafeMerge("尾部范围失效"))?;
    push_str_checked(&mut output, tail)?;
    if output != merged_text {
        return Err(MergeError::UnsafeMerge("编辑重放与预览不一致"));
    }
    Ok(())
}

/// 待确认合并计划：保存预览但只在通过确认后生成事务，避免未确认结果被直接应用。
#[derive(Clone, Debug)]
pub struct MergePlan {
    target: MergeTarget,
    draft: Arc<MergeDraft>,
    invalidated: bool,
}

impl MergePlan {
    /// 从完整差异、块选择和目标绑定构造待确认计划；降级结果与快照不匹配直接拒绝。
    pub fn prepare(
        outcome: &DiffOutcome,
        choices: &[BlockChoice],
        target: MergeTarget,
    ) -> Result<Self, MergeError> {
        let outcome = match outcome {
            DiffOutcome::Complete(result) => result,
            DiffOutcome::Degraded(_) => return Err(MergeError::ReadOnlyDiff),
        };
        let old = outcome.old_snapshot();
        let new = outcome.new_snapshot();
        if old.document_id != Some(target.document_id) {
            return Err(MergeError::LocalDocumentMismatch);
        }
        if old.revision != Some(target.base_revision) {
            return Err(MergeError::LocalRevisionMismatch);
        }
        if old.identity.is_none() {
            return Err(MergeError::SnapshotIdentityMissing);
        }
        if new.identity.as_ref() != Some(&target.disk_identity) {
            return Err(MergeError::IncomingIdentityMismatch);
        }
        let draft = Arc::new(build_merge_draft(outcome, choices)?);
        Ok(Self {
            target,
            draft,
            invalidated: false,
        })
    }

    /// 复用审阅阶段已生成且与当前选择绑定的预览，避免应用前再次整文构建与重放。
    pub(crate) fn prepare_with_draft(
        outcome: &DiffOutcome,
        target: MergeTarget,
        draft: Arc<MergeDraft>,
    ) -> Result<Self, MergeError> {
        let result = match outcome {
            DiffOutcome::Complete(result) => result,
            DiffOutcome::Degraded(_) => return Err(MergeError::ReadOnlyDiff),
        };
        let old = result.old_snapshot();
        let new = result.new_snapshot();
        if old.document_id != Some(target.document_id) {
            return Err(MergeError::LocalDocumentMismatch);
        }
        if old.revision != Some(target.base_revision) {
            return Err(MergeError::LocalRevisionMismatch);
        }
        if old.identity.is_none() {
            return Err(MergeError::SnapshotIdentityMissing);
        }
        if new.identity.as_ref() != Some(&target.disk_identity) {
            return Err(MergeError::IncomingIdentityMismatch);
        }
        Ok(Self {
            target,
            draft,
            invalidated: false,
        })
    }

    /// 返回待确认预览文本与最小编辑，用于确认前展示。
    pub fn draft(&self) -> &MergeDraft {
        self.draft.as_ref()
    }

    /// 返回预览合并文本的只读引用。
    pub fn preview_text(&self) -> &str {
        &self.draft.merged_text
    }

    /// 返回计划绑定的目标身份。
    pub fn target(&self) -> &MergeTarget {
        &self.target
    }

    /// 目标曾经变化后旧计划永久失效，只能重新比较和重新确认。
    pub fn is_invalidated(&self) -> bool {
        self.invalidated
    }

    /// 确认前复核文档、路径、磁盘身份与本地基线修订；通过后才生成单事务与映射表。
    pub fn confirm(
        &mut self,
        observation: &TargetObservation,
    ) -> Result<ConfirmedMerge, MergeError> {
        if self.invalidated {
            return Err(MergeError::ReconfirmationRequired);
        }
        let changes = self
            .target
            .detect_changes(self.target.base_revision, observation);
        if changes.any() {
            self.invalidated = true;
            return Err(MergeError::TargetChanged(changes));
        }
        let transaction = self.draft.transaction(self.target.base_revision);
        let mutation = DocumentMutationMap::from_transaction(&transaction);
        Ok(ConfirmedMerge {
            target: self.target.clone(),
            draft: Arc::clone(&self.draft),
            transaction,
            mutation,
        })
    }
}

/// 已确认合并结果：是可交给共享文档的唯一单事务入口，并附带选区重定位映射。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfirmedMerge {
    target: MergeTarget,
    draft: Arc<MergeDraft>,
    transaction: Transaction,
    mutation: DocumentMutationMap,
}

impl ConfirmedMerge {
    /// 返回已确认的预览草稿，用于应用前展示或核对。
    pub fn draft(&self) -> &MergeDraft {
        self.draft.as_ref()
    }

    /// 返回以基线修订构造的单个事务；应用时必须走共享文档命令入口。
    pub fn transaction(&self) -> &Transaction {
        &self.transaction
    }

    /// 返回与事务对应的 `DocumentMutationMap`。
    pub fn mutation_map(&self) -> &DocumentMutationMap {
        &self.mutation
    }

    /// 按原映射规则重定位基线选区或锚点，避免各视图自行计算偏移。
    pub fn map_selection(&self, selection: SourceSelection) -> SourceSelection {
        self.mutation.map_selection(selection)
    }

    /// 判断确认结果是否保持本地原文；无变化选择不能冒充已应用事务。
    pub fn is_noop(&self) -> bool {
        self.draft.is_noop()
    }

    /// 单个非空事务成功后 revision 必须精确前进 1；无变化选择不产生可绑定修订。
    pub fn expected_applied_revision(&self) -> Result<Option<DocumentRevision>, MergeError> {
        if self.draft.edits.is_empty() {
            return Ok(None);
        }
        self.target
            .base_revision
            .0
            .checked_add(1)
            .map(|revision| Some(DocumentRevision(revision)))
            .ok_or(MergeError::InvalidAppliedRevision)
    }

    /// 绑定共享文档实际应用后的修订；只接受精确的基线 + 1，不接受任意更大修订。
    pub fn bind_applied_revision(
        &self,
        applied_revision: DocumentRevision,
    ) -> Result<AppliedMerge, MergeError> {
        let Some(expected) = self.expected_applied_revision()? else {
            return Err(MergeError::NoChangesToApply);
        };
        if applied_revision != expected {
            return Err(MergeError::UnexpectedAppliedRevision {
                expected,
                actual: applied_revision,
            });
        }
        Ok(AppliedMerge {
            target: self.target.clone(),
            applied_revision,
            invalidated: false,
        })
    }
}

/// 已应用事务的落盘门禁。保存、关闭和退出触发的冲突都复用同一目标与修订复核。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppliedMerge {
    target: MergeTarget,
    applied_revision: DocumentRevision,
    invalidated: bool,
}

impl AppliedMerge {
    /// 返回合并事务应用后绑定的本地修订。
    pub fn applied_revision(&self) -> DocumentRevision {
        self.applied_revision
    }

    /// 返回仍然生效的目标绑定。
    pub fn target(&self) -> &MergeTarget {
        &self.target
    }

    /// 记录一次目标变化后门禁永久失效，避免同一确认在变化回退后被重复放行。
    pub fn is_invalidated(&self) -> bool {
        self.invalidated
    }

    /// 落盘前统一复核目标文档、路径、磁盘身份和应用后的本地修订；变化后必须刷新重确认。
    pub fn validate_before_disk_write(
        &mut self,
        observation: &TargetObservation,
    ) -> Result<(), MergeError> {
        if self.invalidated {
            return Err(MergeError::ReconfirmationRequired);
        }
        let changes = self
            .target
            .detect_changes(self.applied_revision, observation);
        if changes.any() {
            self.invalidated = true;
            return Err(MergeError::TargetChanged(changes));
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
