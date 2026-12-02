// @author kongweiguang

//! 将 GPUI `EntityId` 桥接到无 GPUI 的 `gmark_application::perf` 输入绘制埋点。

use gpui::EntityId;

pub use gmark_application::perf::{
    INPUT_PAINT_KIND_COUNT, InputPaintKind, InputPaintSnapshot, InputPaintStart, InputPaintSurface,
    PendingPaintTrace, TraceSpan, next_input_paint_generation, span, start_input_to_gpui_paint,
};

fn target_id(entity_id: EntityId) -> gmark_application::perf::PerfTargetId {
    gmark_application::perf::PerfTargetId(entity_id.as_u64())
}

/// 从真实输入事件开始计时；元素 `paint` 回调负责取出并记录绘制边界。
pub fn begin_input_to_gpui_paint(
    kind: InputPaintKind,
    entity_id: EntityId,
    snapshot: InputPaintSnapshot,
) {
    gmark_application::perf::begin_input_to_gpui_paint(kind, target_id(entity_id), snapshot);
}

/// 用编辑后的新状态身份登记一次计时，避免旧光标误认领新编辑的样本。
pub fn finish_input_to_gpui_paint(
    started: Option<InputPaintStart>,
    kind: InputPaintKind,
    entity_id: EntityId,
    snapshot: InputPaintSnapshot,
) {
    gmark_application::perf::finish_input_to_gpui_paint(
        started,
        kind,
        target_id(entity_id),
        snapshot,
    );
}

/// 使同一输入表面上尚未完成的 IME 绘制追踪失效。
pub fn invalidate_ime_input_to_gpui_paint(entity_id: EntityId, surface: InputPaintSurface) {
    gmark_application::perf::invalidate_ime_input_to_gpui_paint(target_id(entity_id), surface);
}

/// 在 GPUI `paint` 完成时取出与当前快照匹配的待收敛追踪项。
#[must_use]
pub fn take_input_to_gpui_paint(
    entity_id: EntityId,
    snapshot: InputPaintSnapshot,
) -> [Option<PendingPaintTrace>; INPUT_PAINT_KIND_COUNT] {
    gmark_application::perf::take_input_to_gpui_paint(target_id(entity_id), snapshot)
}
