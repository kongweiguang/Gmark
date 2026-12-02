// @author kongweiguang

//! 根包性能采样薄门面：将 `gpui::EntityId` 桥接至 `gmark_application::perf::PerfTargetId`。

#[cfg(test)]
use gpui::EntityId;

#[cfg(test)]
pub(crate) use gmark_application::perf::{
    INPUT_PAINT_KIND_COUNT, InputPaintKind, InputPaintSnapshot, InputPaintSurface,
    PendingPaintTrace, PerfTargetId,
};
pub(crate) use gmark_application::perf::{emit_document, start};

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
