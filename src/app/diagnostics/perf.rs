// @author kongweiguang

//! 根包性能采样薄门面：将 `gpui::EntityId` 桥接至 `gmark_application::perf::PerfTargetId`。

use gpui::EntityId;

pub(crate) use gmark_application::perf::{
    INPUT_PAINT_KIND_COUNT, InputPaintKind, InputPaintSnapshot, InputPaintStart, InputPaintSurface,
    PendingPaintTrace, PerfTargetId, TraceSpan, emit, emit_document, emit_document_value,
    env_value_enables_trace, next_input_paint_generation, span, start, start_input_to_gpui_paint,
};

/// 从真实输入事件开始计时；将 GPUI `EntityId` 转换为无框架 `PerfTargetId`。
pub(crate) fn begin_input_to_gpui_paint(
    kind: InputPaintKind,
    target: EntityId,
    snapshot: InputPaintSnapshot,
) {
    gmark_application::perf::begin_input_to_gpui_paint(kind, PerfTargetId(target.as_u64()), snapshot);
}

/// 用编辑后的新状态身份登记一次计时，避免旧光标误认领新编辑样本。
pub(crate) fn finish_input_to_gpui_paint(
    started: Option<InputPaintStart>,
    kind: InputPaintKind,
    target: EntityId,
    snapshot: InputPaintSnapshot,
) {
    gmark_application::perf::finish_input_to_gpui_paint(
        started,
        kind,
        PerfTargetId(target.as_u64()),
        snapshot,
    );
}

/// 在 IME 宿主进入终态时丢弃挂起的组合采样。
pub(crate) fn invalidate_ime_input_to_gpui_paint(target: EntityId, surface: InputPaintSurface) {
    gmark_application::perf::invalidate_ime_input_to_gpui_paint(
        PerfTargetId(target.as_u64()),
        surface,
    );
}

/// 在文本元素 paint 边界取出匹配样本并丢弃该表面的过期样本。
pub(crate) fn take_input_to_gpui_paint(
    target: EntityId,
    snapshot: InputPaintSnapshot,
) -> [Option<PendingPaintTrace>; INPUT_PAINT_KIND_COUNT] {
    gmark_application::perf::take_input_to_gpui_paint(PerfTargetId(target.as_u64()), snapshot)
}

#[cfg(test)]
fn store_input_to_gpui_paint(
    pending: &mut [Option<PendingPaintTrace>; INPUT_PAINT_KIND_COUNT],
    kind: InputPaintKind,
    target: EntityId,
    snapshot: InputPaintSnapshot,
    started: std::time::Instant,
) {
    gmark_application::perf::store_input_to_gpui_paint(
        pending,
        kind,
        PerfTargetId(target.as_u64()),
        snapshot,
        started,
    );
}

#[cfg(test)]
fn invalidate_ime_pending_for_surface(
    pending: &mut [Option<PendingPaintTrace>; INPUT_PAINT_KIND_COUNT],
    target: EntityId,
    surface: InputPaintSurface,
) {
    gmark_application::perf::invalidate_ime_pending_for_surface(
        pending,
        PerfTargetId(target.as_u64()),
        surface,
    );
}

#[cfg(test)]
fn take_input_to_gpui_paint_for_target(
    pending: &mut [Option<PendingPaintTrace>; INPUT_PAINT_KIND_COUNT],
    target: EntityId,
    snapshot: InputPaintSnapshot,
) -> [Option<PendingPaintTrace>; INPUT_PAINT_KIND_COUNT] {
    gmark_application::perf::take_input_to_gpui_paint_for_target(
        pending,
        PerfTargetId(target.as_u64()),
        snapshot,
    )
}

#[cfg(test)]
#[path = "../../../tests/unit/app/perf_input.rs"]
mod tests;
