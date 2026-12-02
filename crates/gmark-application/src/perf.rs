// @author kongweiguang

//! 可选的编辑器性能事件采样（零 GPUI 依赖）。
//!
//! 默认关闭；设置 `GMARK_PERF_TRACE=1` 后向 stderr 输出一行一个 JSON 记录。
//! 使用不透明 `PerfTargetId(u64)` 替代 `gpui::EntityId`，使应用层和所有上层壳
//! 共享同一采样器且不反向依赖 GPUI。

use std::cell::RefCell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use gmark_document::Revision;
use gmark_document_core::{DocumentBackendKind, DocumentFormat, OpenPlan, OpenReason};
use serde::Serialize;

static ENABLED: OnceLock<bool> = OnceLock::new();
static SEQUENCE: AtomicU64 = AtomicU64::new(1);
static INPUT_PAINT_GENERATION: AtomicU64 = AtomicU64::new(1);

/// 固定输入交互采样槽位数；与 `InputPaintKind` 变体数量严格一致。
pub const INPUT_PAINT_KIND_COUNT: usize = 4;

/// 宿主渲染实体的无框架数值标识（GPUI 侧传入 `EntityId::as_u64()`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PerfTargetId(pub u64);

thread_local! {
    /// 高频鼠标和候选更新每帧每类只保留最近一次，避免无界排队。
    static INPUT_TO_PAINT: RefCell<[Option<PendingPaintTrace>; INPUT_PAINT_KIND_COUNT]> =
        const { RefCell::new([None; INPUT_PAINT_KIND_COUNT]) };
}

#[derive(Serialize)]
struct TraceRecord<'a> {
    schema_version: u8,
    sequence: u64,
    unix_time_ms: u128,
    event: &'a str,
    elapsed_us: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_bytes: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    success: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    document_format: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    document_backend: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    open_reason: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<u64>,
}

/// 需要追踪到文本 paint 边界的输入交互分类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputPaintKind {
    Typing,
    SelectionDrag,
    ImePreedit,
    ImeCommit,
}

impl InputPaintKind {
    /// 固定槽位避免热路径构造 map；枚举新增值时须同步调整 `INPUT_PAINT_KIND_COUNT`。
    pub const fn slot(self) -> usize {
        match self {
            Self::Typing => 0,
            Self::SelectionDrag => 1,
            Self::ImePreedit => 2,
            Self::ImeCommit => 3,
        }
    }

    /// 事件名保持低基数，便于离线聚合 p50/p95 且不携带文档内容。
    pub const fn event_name(self) -> &'static str {
        match self {
            Self::Typing => "typing_to_gpui_text_paint",
            Self::SelectionDrag => "selection_drag_to_gpui_text_paint",
            Self::ImePreedit => "ime_preedit_to_gpui_text_paint",
            Self::ImeCommit => "ime_commit_to_gpui_text_paint",
        }
    }
}

/// 同一实体内部可独立绘制的文本输入表面。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputPaintSurface {
    BlockText,
    CodeLanguage,
    MathSource,
}

/// 标识一次已渲染输入状态，不持有正文或视图元数据。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputPaintSnapshot {
    pub surface: InputPaintSurface,
    pub revision: Revision,
    pub selection_start: usize,
    pub selection_end: usize,
    pub selection_reversed: bool,
    pub editor_selection: Option<(usize, usize)>,
    pub composition_generation: Option<u64>,
}

/// 在输入处理器修改本地模型前捕获的起始时刻。
#[derive(Clone, Copy, Debug)]
pub struct InputPaintStart {
    started: Instant,
}

/// 等待文本元素 paint 回调认领的采样样本。
#[derive(Clone, Copy, Debug)]
pub struct PendingPaintTrace {
    pub kind: InputPaintKind,
    target: PerfTargetId,
    snapshot: InputPaintSnapshot,
    pub started: Instant,
}

/// 解析环境变量字符串是否启用性能跟踪。
pub fn env_value_enables_trace(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn enabled() -> bool {
    *ENABLED.get_or_init(|| {
        std::env::var("GMARK_PERF_TRACE")
            .ok()
            .is_some_and(|value| env_value_enables_trace(&value))
    })
}

/// 开启采样时返回当前单调时钟，否则零开销返回 `None`。
pub fn start() -> Option<Instant> {
    enabled().then(Instant::now)
}

/// 仅在显式采样时记录同步阶段，默认不读取时钟；提前返回也保留耗时，且不携带正文。
pub fn span(event: &'static str) -> TraceSpan {
    TraceSpan {
        event,
        started: start(),
    }
}

/// RAII 同步阶段计时守卫。
pub struct TraceSpan {
    event: &'static str,
    started: Option<Instant>,
}

impl Drop for TraceSpan {
    /// 所有退出路径共享计时终点，不为诊断改变输入事务顺序。
    fn drop(&mut self) {
        if let Some(started) = self.started {
            emit(self.event, started, None, None, None);
        }
    }
}

/// 在输入处理器修改状态前记录起始时间。
pub fn start_input_to_gpui_paint() -> Option<InputPaintStart> {
    enabled().then(|| InputPaintStart {
        started: Instant::now(),
    })
}

/// 从真实输入事件开始计时；元素 `paint` 回调负责取出并记录绘制边界。
pub fn begin_input_to_gpui_paint(
    kind: InputPaintKind,
    target: PerfTargetId,
    snapshot: InputPaintSnapshot,
) {
    if !enabled() {
        return;
    }
    INPUT_TO_PAINT.with(|traces| {
        if let Ok(mut traces) = traces.try_borrow_mut() {
            store_input_to_gpui_paint(&mut traces, kind, target, snapshot, Instant::now());
        }
    });
}

/// 用编辑后的新状态身份登记一次计时，避免旧光标误认领新编辑的样本。
pub fn finish_input_to_gpui_paint(
    started: Option<InputPaintStart>,
    kind: InputPaintKind,
    target: PerfTargetId,
    snapshot: InputPaintSnapshot,
) {
    let Some(started) = started else {
        return;
    };
    if !enabled() {
        return;
    }
    INPUT_TO_PAINT.with(|traces| {
        if let Ok(mut traces) = traces.try_borrow_mut() {
            store_input_to_gpui_paint(&mut traces, kind, target, snapshot, started.started);
        }
    });
}

/// 仅在开启采样时分配组合输入代次，区分共享同一选区的连续 IME 候选。
pub fn next_input_paint_generation() -> Option<u64> {
    enabled().then(|| INPUT_PAINT_GENERATION.fetch_add(1, Ordering::Relaxed))
}

/// 在 IME 宿主进入终态时丢弃挂起的组合采样，避免泄漏到后续绘制。
pub fn invalidate_ime_input_to_gpui_paint(target: PerfTargetId, surface: InputPaintSurface) {
    if !enabled() {
        return;
    }
    INPUT_TO_PAINT.with(|traces| {
        let Ok(mut pending) = traces.try_borrow_mut() else {
            return;
        };
        invalidate_ime_pending_for_surface(&mut pending, target, surface);
    });
}

/// 在真实文本 paint 时取出匹配样本，并顺便清理该表面的过期样本。
pub fn take_input_to_gpui_paint(
    target: PerfTargetId,
    snapshot: InputPaintSnapshot,
) -> [Option<PendingPaintTrace>; INPUT_PAINT_KIND_COUNT] {
    if !enabled() {
        return [None; INPUT_PAINT_KIND_COUNT];
    }
    INPUT_TO_PAINT.with(|traces| {
        let Ok(mut pending) = traces.try_borrow_mut() else {
            return [None; INPUT_PAINT_KIND_COUNT];
        };
        take_input_to_gpui_paint_for_target(&mut pending, target, snapshot)
    })
}

/// 在有界槽位数组中按交互类别覆写最新待认领样本。
pub fn store_input_to_gpui_paint(
    pending: &mut [Option<PendingPaintTrace>; INPUT_PAINT_KIND_COUNT],
    kind: InputPaintKind,
    target: PerfTargetId,
    snapshot: InputPaintSnapshot,
    started: Instant,
) {
    pending[kind.slot()] = Some(PendingPaintTrace {
        kind,
        target,
        snapshot,
        started,
    });
}

/// 仅移除指定目标与表面的 IME 组合样本，保留普通输入与拖拽样本。
pub fn invalidate_ime_pending_for_surface(
    pending: &mut [Option<PendingPaintTrace>; INPUT_PAINT_KIND_COUNT],
    target: PerfTargetId,
    surface: InputPaintSurface,
) {
    for kind in [InputPaintKind::ImePreedit, InputPaintKind::ImeCommit] {
        let slot = kind.slot();
        if pending[slot]
            .is_some_and(|trace| trace.target == target && trace.snapshot.surface == surface)
        {
            pending[slot] = None;
        }
    }
}

/// 保留其他目标和表面的样本，消费当前表面匹配的样本并原地丢弃已过期样本。
pub fn take_input_to_gpui_paint_for_target(
    pending: &mut [Option<PendingPaintTrace>; INPUT_PAINT_KIND_COUNT],
    target: PerfTargetId,
    snapshot: InputPaintSnapshot,
) -> [Option<PendingPaintTrace>; INPUT_PAINT_KIND_COUNT] {
    let mut ready = [None; INPUT_PAINT_KIND_COUNT];
    for (slot, trace) in pending.iter_mut().enumerate() {
        let Some(sample) = trace.as_ref() else {
            continue;
        };
        if sample.target != target || sample.snapshot.surface != snapshot.surface {
            continue;
        }
        let Some(sample) = trace.take() else {
            continue;
        };
        if sample.snapshot.matches(sample.kind, snapshot) {
            ready[slot] = Some(sample);
        }
    }
    ready
}

impl InputPaintSnapshot {
    /// 本地输入允许紧随一次源码提交递增 revision；IME 候选仍要求精确匹配组合代次。
    fn matches(self, kind: InputPaintKind, current: Self) -> bool {
        let revision_matches = self.revision == current.revision
            || (matches!(kind, InputPaintKind::Typing | InputPaintKind::ImeCommit)
                && self
                    .revision
                    .get()
                    .checked_add(1)
                    .is_some_and(|revision| current.revision == Revision::from_u64(revision)));
        self.surface == current.surface
            && revision_matches
            && self.selection_start == current.selection_start
            && self.selection_end == current.selection_end
            && self.selection_reversed == current.selection_reversed
            && self.editor_selection == current.editor_selection
            && (!matches!(kind, InputPaintKind::ImePreedit | InputPaintKind::ImeCommit)
                || self.composition_generation == current.composition_generation)
    }
}

impl PendingPaintTrace {
    /// 记录文本元素已进入 GPUI paint；这仍不证明操作系统已呈现该帧。
    pub fn record_gpui_text_paint(self) {
        emit(
            self.kind.event_name(),
            self.started,
            None,
            None,
            Some("GPUI text element paint boundary; not platform present"),
        );
    }
}

/// 发射一条通用性能事件记录。
pub fn emit(
    event: &'static str,
    started: Instant,
    source_bytes: Option<usize>,
    success: Option<bool>,
    detail: Option<&str>,
) {
    if !enabled() {
        return;
    }
    let elapsed_us = started.elapsed().as_micros().min(u64::MAX as u128) as u64;
    let record = TraceRecord {
        schema_version: 1,
        sequence: SEQUENCE.fetch_add(1, Ordering::Relaxed),
        unix_time_ms: unix_time_ms(),
        event,
        elapsed_us,
        source_bytes,
        success,
        detail,
        document_format: None,
        document_backend: None,
        open_reason: None,
        value: None,
    };
    emit_record(&record);
}

/// 记录文档生命周期边界。字段只接受封闭领域枚举和数值，禁止正文、路径或错误文本
/// 进入本地诊断；这样即使用户显式开启 trace，也不会泄露文档内容与文件位置。
pub fn emit_document(
    event: &'static str,
    started: Instant,
    source_bytes: Option<usize>,
    success: Option<bool>,
    format: &DocumentFormat,
    plan: &OpenPlan,
    detail: Option<&'static str>,
) {
    if !enabled() {
        return;
    }
    let record = TraceRecord {
        schema_version: 1,
        sequence: SEQUENCE.fetch_add(1, Ordering::Relaxed),
        unix_time_ms: unix_time_ms(),
        event,
        elapsed_us: started.elapsed().as_micros().min(u64::MAX as u128) as u64,
        source_bytes,
        success,
        detail,
        document_format: Some(document_format_name(format)),
        document_backend: Some(document_backend_name(plan.backend)),
        open_reason: Some(open_reason_name(plan.reason)),
        value: None,
    };
    emit_record(&record);
}

/// 记录有界缓存和取消计数。调用方只在新峰值或离散状态变化时调用，避免每帧刷日志。
pub fn emit_document_value(
    event: &'static str,
    value: u64,
    format: &DocumentFormat,
    plan: &OpenPlan,
) {
    if !enabled() {
        return;
    }
    let record = TraceRecord {
        schema_version: 1,
        sequence: SEQUENCE.fetch_add(1, Ordering::Relaxed),
        unix_time_ms: unix_time_ms(),
        event,
        elapsed_us: 0,
        source_bytes: None,
        success: None,
        detail: None,
        document_format: Some(document_format_name(format)),
        document_backend: Some(document_backend_name(plan.backend)),
        open_reason: Some(open_reason_name(plan.reason)),
        value: Some(value),
    };
    emit_record(&record);
}

fn unix_time_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis())
}

fn document_format_name(format: &DocumentFormat) -> &'static str {
    match format {
        DocumentFormat::PlainText => "plain_text",
        DocumentFormat::Markdown => "markdown",
        DocumentFormat::Json => "json",
        DocumentFormat::JsonLines => "json_lines",
        DocumentFormat::Delimited { delimiter: b'\t' } => "tsv",
        DocumentFormat::Delimited { .. } => "csv",
    }
}

fn document_backend_name(backend: DocumentBackendKind) -> &'static str {
    match backend {
        DocumentBackendKind::Resident => "resident",
        DocumentBackendKind::Paged => "paged",
    }
}

fn open_reason_name(reason: OpenReason) -> &'static str {
    match reason {
        OpenReason::WithinResidentLimits => "within_resident_limits",
        OpenReason::ForcedSafeSource => "forced_safe_source",
        OpenReason::ByteLimitExceeded => "byte_limit_exceeded",
    }
}

fn emit_record(record: &TraceRecord<'_>) {
    if let Ok(json) = serde_json::to_string(&record) {
        eprintln!("gmark_perf {json}");
    }
}
