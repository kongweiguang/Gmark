// @author kongweiguang

//! Regression tests for `SourceSurfaceView` typing-transaction Undo coalescing,
//! persistent vertical `preferred_visual_x` navigation, and IME Undo/Redo guards.

use crate::common;

use gmark_document_core::FormatId;
use gmark_plugin_source::{SourceSurfaceConfig, SourceSurfaceView};
use gmark_ui::actions::{FocusNext, FocusPrev, MoveLeft};
use gmark_workbench::{CommandDispatchResult, DocumentCommand};
use gpui::{CompositionEnd, EntityInputHandler, TestAppContext};

#[gpui::test]
async fn source_surface_coalesces_continuous_typing_and_breaks_on_newline(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let (view, visual) = cx.add_window_view(|_window, cx| {
        SourceSurfaceView::new_untitled(
            FormatId::PLAIN_TEXT,
            "start",
            SourceSurfaceConfig::default(),
            cx,
        )
        .unwrap_or_else(|err| panic!("failed to create SourceSurfaceView: {err}"))
    });
    visual.run_until_parked();

    view.update(visual, |surface, cx| {
        assert!(surface.replace_document_range_typing(5..5, "a", cx));
        assert!(surface.replace_document_range_typing(6..6, "b", cx));
        assert!(surface.replace_document_range_typing(7..7, "c", cx));
        // Newline breaks the typing group.
        assert!(surface.replace_document_range_typing(8..8, "\n", cx));
        assert!(surface.replace_document_range_typing(9..9, "x", cx));
        assert!(surface.replace_document_range_typing(10..10, "y", cx));
    });

    let read_all = |surface: &SourceSurfaceView| {
        let bytes = surface
            .document()
            .read_range(0..surface.document().len())
            .unwrap_or_default();
        String::from_utf8(bytes).unwrap_or_default()
    };

    view.read_with(visual, |surface, _| {
        assert_eq!(read_all(surface), "startabc\nxy");
    });

    // Undo 1 reverts coalesced "xy".
    view.update(visual, |surface, cx| {
        assert!(surface.perform_undo(cx));
        assert_eq!(read_all(surface), "startabc\n");
    });
    // Undo 2 reverts newline.
    view.update(visual, |surface, cx| {
        assert!(surface.perform_undo(cx));
        assert_eq!(read_all(surface), "startabc");
    });
    // Undo 3 reverts coalesced "abc" in one step.
    view.update(visual, |surface, cx| {
        assert!(surface.perform_undo(cx));
        assert_eq!(read_all(surface), "start");
    });
}

#[gpui::test]
async fn source_surface_preserves_preferred_visual_x_across_empty_line_and_clears_on_horizontal_move(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let (view, visual) = cx.add_window_view(|_window, cx| {
        SourceSurfaceView::new_untitled(
            FormatId::PLAIN_TEXT,
            "0123456789\n\nabcdefghij",
            SourceSurfaceConfig::default(),
            cx,
        )
        .unwrap_or_else(|err| panic!("failed to create SourceSurfaceView: {err}"))
    });
    visual.run_until_parked();

    // Focus line 0 at column 6.
    view.update_in(visual, |surface, window, cx| {
        window.activate_window();
        surface.focus_line_at(0, 6, window, cx);
    });
    visual.run_until_parked();

    // Press Down -> lands on empty line 1 (col 0).
    visual.dispatch_action(FocusNext);
    visual.run_until_parked();
    view.read_with(visual, |surface, _| {
        assert_eq!(surface.active_line(), 1);
    });

    // Press Down again -> lands on line 2 near column 6, NOT column 0!
    visual.dispatch_action(FocusNext);
    visual.run_until_parked();
    let col_on_line2 = view.read_with(visual, |surface, _| {
        assert_eq!(surface.active_line(), 2);
        let row_start = surface.document().line_range(2).map_or(0, |r| r.start);
        surface
            .document()
            .selection()
            .head
            .byte_offset
            .saturating_sub(row_start)
    });
    assert!(
        col_on_line2 >= 4,
        "vertical Down across empty line must preserve desired X column, got col {col_on_line2}"
    );

    // Move horizontally Left -> resets preferred_visual_x, then Up twice lands near the new column.
    visual.dispatch_action(MoveLeft);
    visual.run_until_parked();
    let col_after_left = view.read_with(visual, |surface, _| {
        let row_start = surface.document().line_range(2).map_or(0, |r| r.start);
        surface
            .document()
            .selection()
            .head
            .byte_offset
            .saturating_sub(row_start)
    });
    assert_eq!(col_after_left, col_on_line2.saturating_sub(1));

    visual.dispatch_action(FocusPrev);
    visual.run_until_parked();
    visual.dispatch_action(FocusPrev);
    visual.run_until_parked();
    view.read_with(visual, |surface, _| {
        assert_eq!(surface.active_line(), 0);
        let col_on_line0 = surface.document().selection().head.byte_offset;
        assert!(
            col_on_line0 >= 3,
            "vertical Up across empty line must preserve horizontal column, got col {col_on_line0}"
        );
    });
}

#[gpui::test]
async fn source_surface_guards_undo_during_active_ime_composition(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let (view, visual) = cx.add_window_view(|_window, cx| {
        SourceSurfaceView::new_untitled(
            FormatId::PLAIN_TEXT,
            "base",
            SourceSurfaceConfig::default(),
            cx,
        )
        .unwrap_or_else(|err| panic!("failed to create SourceSurfaceView: {err}"))
    });
    visual.run_until_parked();

    let read_doc = |surface: &SourceSurfaceView| -> String {
        let bytes = surface
            .document()
            .read_range(0..surface.document().len())
            .unwrap_or_default();
        String::from_utf8(bytes).unwrap_or_default()
    };

    view.update_in(visual, |surface, window, cx| {
        window.activate_window();
        assert!(surface.replace_document_range_typing(4..4, "!", cx));
        surface.focus_line_at(0, 5, window, cx);
        let Some(mounted) = surface.mounted_line(0) else {
            panic!("row 0 must be mounted after focus_line_at");
        };

        // Start native IME composition on the actual mounted row.
        mounted.update(cx, |src, cx| {
            src.composition_started(window, cx);
            src.replace_and_mark_text_in_range(None, "zhong", None, window, cx);
            assert!(src.has_ime_composition());
        });
        assert!(surface.has_active_ime_composition(cx));

        // While IME composition is active, both Undo and Redo must be guarded without mutating text.
        assert_eq!(
            surface.dispatch_document_command(DocumentCommand::Undo, window, cx),
            CommandDispatchResult::Handled
        );
        assert_eq!(read_doc(surface), "base!");
        assert_eq!(
            surface.dispatch_document_command(DocumentCommand::Redo, window, cx),
            CommandDispatchResult::Handled
        );
        assert_eq!(read_doc(surface), "base!");

        // Commit a single Chinese character via IME; it must break out of the preceding typing group.
        mounted.update(cx, |src, cx| {
            src.replace_text_in_range(None, "中", window, cx);
            src.composition_ended(CompositionEnd::Committed, window, cx);
        });
    });
    visual.run_until_parked();

    view.update_in(visual, |surface, window, cx| {
        assert!(!surface.has_active_ime_composition(cx));
        assert_eq!(read_doc(surface), "base!中");

        // First Undo reverts ONLY the IME commit, not the preceding ASCII typing group.
        assert_eq!(
            surface.dispatch_document_command(DocumentCommand::Undo, window, cx),
            CommandDispatchResult::Handled
        );
        assert_eq!(read_doc(surface), "base!");

        // Second Undo reverts the preceding typing group back to "base".
        assert_eq!(
            surface.dispatch_document_command(DocumentCommand::Undo, window, cx),
            CommandDispatchResult::Handled
        );
        assert_eq!(read_doc(surface), "base");
    });
}

/// When the IME of the same group overwrites the same line and refreshes the line window through
/// sharing, it is necessary to reject the combination and synchronize the new text. Subsequent
/// submissions cannot use the old combined text to overwrite the changes made by the other party.
#[gpui::test]
async fn source_ime_conflict_on_same_line_sync_rejects_composition_without_overwrite(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let (view, visual) = cx.add_window_view(|_window, cx| {
        SourceSurfaceView::new_untitled(
            FormatId::PLAIN_TEXT,
            "base",
            SourceSurfaceConfig::default(),
            cx,
        )
        .unwrap_or_else(|err| panic!("failed to create SourceSurfaceView: {err}"))
    });
    visual.run_until_parked();
    view.update_in(visual, |surface, window, cx| {
        window.activate_window();
        surface.focus_line_at(0, 4, window, cx);
        let mounted = surface.mounted_line(0).expect("mounted row 0");
        mounted.update(cx, |src, cx| {
            src.composition_started(window, cx);
            src.replace_and_mark_text_in_range(None, "zhong", None, window, cx);
            assert!(src.has_ime_composition());
        });
        surface
            .document()
            .replace_range(0..4, "sibling")
            .expect("sibling same-line edit");
        surface.sync_from_shared_document(cx);
        mounted.update(cx, |src, cx| {
            assert_eq!(src.text(), "sibling");
            src.replace_text_in_range(None, "中", window, cx);
            src.composition_ended(CompositionEnd::Committed, window, cx);
            assert!(!src.has_ime_composition());
        });
    });
    visual.run_until_parked();
    view.read_with(visual, |surface, cx| {
        let bytes = surface
            .document()
            .read_range(0..surface.document().len())
            .unwrap_or_default();
        assert_eq!(String::from_utf8(bytes).unwrap_or_default(), "sibling");
        let mounted = surface.mounted_line(0).expect("mounted row 0");
        assert_eq!(mounted.read(cx).text(), "sibling");
    });
}

/// When the read-back is submitted before the shared synchronization process begins, the basic
/// revision/original validation must reject the old line diff. Instead, the same line modifications
/// from the sibling view should be retained, and the line entity should be read-back as the
/// authoritative text.
#[gpui::test]
async fn source_ime_conflict_before_sync_rejects_stale_commit_without_overwrite(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let (view, visual) = cx.add_window_view(|_window, cx| {
        SourceSurfaceView::new_untitled(
            FormatId::PLAIN_TEXT,
            "base",
            SourceSurfaceConfig::default(),
            cx,
        )
        .unwrap_or_else(|err| panic!("failed to create SourceSurfaceView: {err}"))
    });
    visual.run_until_parked();
    view.update_in(visual, |surface, window, cx| {
        window.activate_window();
        surface.focus_line_at(0, 4, window, cx);
        let mounted = surface.mounted_line(0).expect("mounted row 0");
        mounted.update(cx, |src, cx| {
            src.composition_started(window, cx);
            src.replace_and_mark_text_in_range(None, "zhong", None, window, cx);
            assert!(src.has_ime_composition());
        });
        surface
            .document()
            .replace_range(0..4, "sibling")
            .expect("sibling same-line edit");
        // Do not call sync_from_shared_document: Let the submission event carry the old window and revisions along with it.
        mounted.update(cx, |src, cx| {
            src.replace_text_in_range(None, "中", window, cx);
            src.composition_ended(CompositionEnd::Committed, window, cx);
        });
    });
    visual.run_until_parked();
    view.read_with(visual, |surface, cx| {
        let bytes = surface
            .document()
            .read_range(0..surface.document().len())
            .unwrap_or_default();
        assert_eq!(String::from_utf8(bytes).unwrap_or_default(), "sibling");
        let mounted = surface.mounted_line(0).expect("mounted row 0");
        assert_eq!(mounted.read(cx).text(), "sibling");
    });
}
