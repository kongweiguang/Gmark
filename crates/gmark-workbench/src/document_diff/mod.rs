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
