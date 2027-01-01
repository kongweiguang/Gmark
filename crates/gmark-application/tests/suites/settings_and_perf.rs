// @author kongweiguang

//! GPUI-free `perf` instrumentation unit tests.

use std::time::{Duration, Instant};

use gmark_application::perf::{
    INPUT_PAINT_KIND_COUNT, InputPaintKind, InputPaintSnapshot, InputPaintSurface,
    PendingPaintTrace, PerfTargetId, env_value_enables_trace, invalidate_ime_pending_for_surface,
    store_input_to_gpui_paint, take_input_to_gpui_paint_for_target,
};
use gmark_document::Revision;

fn snapshot(
    surface: InputPaintSurface,
    revision: u64,
    selection: (usize, usize),
    composition_generation: Option<u64>,
) -> InputPaintSnapshot {
    InputPaintSnapshot {
        surface,
        revision: Revision::from_u64(revision),
        selection_start: selection.0,
        selection_end: selection.1,
        selection_reversed: false,
        editor_selection: None,
        composition_generation,
    }
}

#[test]
fn perf_input_kinds_have_stable_event_names_and_slots() {
    let kinds = [
        InputPaintKind::Typing,
        InputPaintKind::SelectionDrag,
        InputPaintKind::ImePreedit,
        InputPaintKind::ImeCommit,
    ];
    assert_eq!(
        kinds.map(InputPaintKind::event_name),
        [
            "typing_to_gpui_text_paint",
            "selection_drag_to_gpui_text_paint",
            "ime_preedit_to_gpui_text_paint",
            "ime_commit_to_gpui_text_paint",
        ]
    );
    assert_eq!(kinds.map(InputPaintKind::slot), [0, 1, 2, 3]);
    assert!(env_value_enables_trace("1"));
    assert!(env_value_enables_trace("TRUE"));
    assert!(!env_value_enables_trace("0"));
}

#[test]
fn perf_input_paint_tracks_targets_revisions_and_ime_generations() {
    let target = PerfTargetId(1);
    let other = PerfTargetId(2);
    let started = Instant::now();
    let later = started + Duration::from_millis(1);
    let mut pending: [Option<PendingPaintTrace>; INPUT_PAINT_KIND_COUNT] = [None; 4];

    let base = snapshot(InputPaintSurface::BlockText, 8, (5, 5), None);
    let committed = snapshot(InputPaintSurface::BlockText, 9, (5, 5), None);
    let too_far = snapshot(InputPaintSurface::BlockText, 10, (5, 5), None);

    store_input_to_gpui_paint(&mut pending, InputPaintKind::Typing, target, base, started);
    store_input_to_gpui_paint(&mut pending, InputPaintKind::Typing, target, base, later);
    store_input_to_gpui_paint(
        &mut pending,
        InputPaintKind::SelectionDrag,
        other,
        base,
        started,
    );
    assert_eq!(pending[0].map(|trace| trace.started), Some(later));

    let ready = take_input_to_gpui_paint_for_target(&mut pending, target, committed);
    assert!(ready[InputPaintKind::Typing.slot()].is_some());
    assert!(pending[InputPaintKind::SelectionDrag.slot()].is_some());

    store_input_to_gpui_paint(&mut pending, InputPaintKind::Typing, target, base, started);
    let rejected = take_input_to_gpui_paint_for_target(&mut pending, target, too_far);
    assert!(rejected[InputPaintKind::Typing.slot()].is_none());

    let prev_ime = snapshot(InputPaintSurface::BlockText, 4, (6, 6), Some(7));
    let next_ime = snapshot(InputPaintSurface::BlockText, 4, (6, 6), Some(8));
    store_input_to_gpui_paint(
        &mut pending,
        InputPaintKind::ImePreedit,
        target,
        prev_ime,
        started,
    );
    let mismatched = take_input_to_gpui_paint_for_target(&mut pending, target, next_ime);
    assert!(mismatched[InputPaintKind::ImePreedit.slot()].is_none());

    let lang = snapshot(InputPaintSurface::CodeLanguage, 5, (2, 2), Some(12));
    store_input_to_gpui_paint(
        &mut pending,
        InputPaintKind::Typing,
        target,
        prev_ime,
        started,
    );
    store_input_to_gpui_paint(
        &mut pending,
        InputPaintKind::ImePreedit,
        target,
        prev_ime,
        started,
    );
    store_input_to_gpui_paint(
        &mut pending,
        InputPaintKind::ImeCommit,
        target,
        lang,
        started,
    );
    invalidate_ime_pending_for_surface(&mut pending, target, InputPaintSurface::BlockText);
    assert!(pending[InputPaintKind::Typing.slot()].is_some());
    assert!(pending[InputPaintKind::ImePreedit.slot()].is_none());
    assert!(pending[InputPaintKind::ImeCommit.slot()].is_some());
}
