// @author kongweiguang

//! Bridges GPUI `EntityId` to the GPUI-free `gmark_application::perf` input-to-paint instrumentation.

use gpui::EntityId;

pub use gmark_application::perf::{
    INPUT_PAINT_KIND_COUNT, InputPaintKind, InputPaintSnapshot, InputPaintStart, InputPaintSurface,
    PendingPaintTrace, TraceSpan, next_input_paint_generation, span, start_input_to_gpui_paint,
};

fn target_id(entity_id: EntityId) -> gmark_application::perf::PerfTargetId {
    gmark_application::perf::PerfTargetId(entity_id.as_u64())
}

/// Starts timing at the real input event; the element `paint` callback takes it out and records the paint boundary.
pub fn begin_input_to_gpui_paint(
    kind: InputPaintKind,
    entity_id: EntityId,
    snapshot: InputPaintSnapshot,
) {
    gmark_application::perf::begin_input_to_gpui_paint(kind, target_id(entity_id), snapshot);
}

/// Registers a timing with the post-edit new state identity, preventing the old cursor from claiming samples of newer edits.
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

/// Invalidates unfinished IME paint tracking on the same input surface.
pub fn invalidate_ime_input_to_gpui_paint(entity_id: EntityId, surface: InputPaintSurface) {
    gmark_application::perf::invalidate_ime_input_to_gpui_paint(target_id(entity_id), surface);
}

/// On GPUI `paint` completion, takes out pending convergence entries matching the current snapshot.
#[must_use]
pub fn take_input_to_gpui_paint(
    entity_id: EntityId,
    snapshot: InputPaintSnapshot,
) -> [Option<PendingPaintTrace>; INPUT_PAINT_KIND_COUNT] {
    gmark_application::perf::take_input_to_gpui_paint(target_id(entity_id), snapshot)
}
