// @author kongweiguang

//! BUG-08 regression tests: window-wide unique `OverlayStack` exclusivity and focus-restoration invariants.
//! - Transient overlays are strictly mutually exclusive;
//! - Opening a modal dialog force-collapses transient overlays, and transient overlays are blocked while a modal is active;
//! - Escape collapses in the order "transient first -> cancelable modal" and restores the original editor focus when the overlay stack empties;
//! - Window blur collapses only transient overlays without harming modal dialogs;
//! - With multi-pane rendering, only a single window-level overlay layer exists.

use crate::common;

use std::path::PathBuf;
use std::sync::Arc;

use gmark_application::workflows::CloseTargetScope;
use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_workbench::{
    CommandPaletteOverlay, ContextMenuOverlay, DocumentCommand, ExportProgressModal,
    ExternalConflictModal, ModalDialogState, OverlayDismissOutcome, PaneSplitDirection,
    ResourceTitleModal, TableInsertModal, TransientOverlayState, UnsavedChangesModal, Workbench,
};
use gpui::{Focusable, TestAppContext, px, size};

use common::{MockDocData, MockPaneItem, init_test_app};

#[gpui::test]
fn overlay_stack_enforces_exclusivity_and_single_window_render(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    let doc = MockDocData::new("doc.md", "# Title", None, true);
    visual_cx.update(|window, cx| {
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc,
            "live",
            None,
            cx,
        );
        workbench.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(item.into_any(), cx)
                .expect("open item");
            let _ = wb
                .split_focused(PaneSplitDirection::Right, true, None, window, cx)
                .expect("split right");

            // 1. Open the command palette
            assert!(wb.open_transient(
                TransientOverlayState::CommandPalette(CommandPaletteOverlay {
                    query: "find".into(),
                    selected_index: 0,
                    commands: Vec::new(),
                }),
                cx,
            ));
            assert_eq!(
                wb.overlays()
                    .transient()
                    .map(TransientOverlayState::kind_name),
                Some("command_palette")
            );

            // 2. Open the context menu -> automatically replaces the command palette (transient exclusivity)
            assert!(wb.open_transient(
                TransientOverlayState::ContextMenu(ContextMenuOverlay {
                    title: None,
                    anchor_x: 40.0,
                    anchor_y: 80.0,
                    items: Vec::new(),
                }),
                cx,
            ));
            assert_eq!(
                wb.overlays()
                    .transient()
                    .map(TransientOverlayState::kind_name),
                Some("context_menu")
            );

            // 3. Open the unsaved-close modal -> automatically collapses the context menu
            wb.open_modal(
                ModalDialogState::UnsavedChanges(UnsavedChangesModal {
                    scope: CloseTargetScope::Window,
                    target_pane_tab: None,
                    dirty_count: 1,
                    summary: "Save changes?".into(),
                }),
                cx,
            );
            assert!(wb.overlays().has_modal());
            assert!(!wb.overlays().has_transient());

            // 4. Transient overlays may not stack while a modal is active
            let rejected = wb.open_transient(
                TransientOverlayState::CommandPalette(CommandPaletteOverlay {
                    query: "".into(),
                    selected_index: 0,
                    commands: Vec::new(),
                }),
                cx,
            );
            assert!(!rejected);
            assert!(!wb.overlays().has_transient());
            assert_eq!(
                wb.overlays().modal().map(ModalDialogState::kind_name),
                Some("unsaved_changes")
            );

            // 5. The window accessibility snapshot exposes a unique modal action set
            let a11y = wb.accessibility_snapshot(cx);
            assert_eq!(a11y.close_actions, vec!["Cancel", "Discard", "Save"]);
        });
    });

    // Run a full render frame with multiple panes; confirm the single window-level overlay stack renders stably without panicking.
    visual_cx.run_until_parked();
}

#[gpui::test]
fn escape_and_blur_dismiss_overlays_and_restore_focus(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    let doc = MockDocData::new("focus.md", "focus content", None, false);
    let focus_handle = visual_cx.update(|window, cx| {
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc,
            "live",
            None,
            cx,
        );
        let handle = item.view_entity.focus_handle(cx);
        workbench.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(item.into_any(), cx)
                .expect("open item");
        });
        window.focus(&handle, cx);
        handle
    });
    visual_cx.run_until_parked();

    visual_cx.update(|window, cx| {
        assert!(focus_handle.is_focused(window));

        // Open a transient overlay, move focus to the workbench root container, then press Escape: focus should restore to the original editor handle.
        workbench.update(cx, |wb, cx| {
            assert!(wb.open_transient(
                TransientOverlayState::CommandPalette(CommandPaletteOverlay {
                    query: "go".into(),
                    selected_index: 0,
                    commands: Vec::new(),
                }),
                cx,
            ));
            assert!(wb.overlays().saved_focus().is_some());
        });

        let wb_handle = workbench.read_with(cx, gpui::Focusable::focus_handle);
        window.focus(&wb_handle, cx);
        assert!(!focus_handle.is_focused(window));

        let dismissed = workbench.update(cx, |wb, cx| wb.dismiss_escape(window, cx));
        assert_eq!(dismissed, OverlayDismissOutcome::DismissedTransient);
        assert!(
            focus_handle.is_focused(window),
            "closing last overlay via Escape must restore original editor focus"
        );

        // Open a non-cancelable export-progress modal -> Escape is intercepted and blur does not close the modal.
        workbench.update(cx, |wb, cx| {
            wb.open_modal(
                ModalDialogState::ExportProgress(ExportProgressModal {
                    label: "Exporting PDF".into(),
                    progress: Some(0.5),
                    cancellable: false,
                }),
                cx,
            );
            assert!(!wb.dismiss_on_blur(cx));
            assert_eq!(
                wb.dismiss_escape(window, cx),
                OverlayDismissOutcome::BlockedByNonDismissibleModal
            );
            assert!(wb.overlays().has_modal());
        });
    });
}

/// Returns the identity of the modal control that truly holds window focus right now.
fn focused_modal_control(
    workbench: &gpui::Entity<Workbench>,
    visual_cx: &mut gpui::VisualTestContext,
) -> Option<&'static str> {
    visual_cx.update(|window, cx| {
        workbench.read_with(cx, |workbench, cx| {
            workbench.overlays().modal_focused_control(&*window, cx)
        })
    })
}

/// Forces one render frame so modal layout registration and focus correction take effect.
fn draw_modal_frame(visual_cx: &mut gpui::VisualTestContext) {
    visual_cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
}

/// Narrow-window dark-theme conflict dialog: opens with Cancel as the default; Tab/Shift+Tab cycles without disturbing the underlying editor,
/// Enter/Space activates only the currently focused button, and Esc closes the dialog and restores the original editor focus.
#[gpui::test]
fn conflict_modal_keyboard_focus_traps_keys_and_restores_editor_focus(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual_cx.simulate_resize(size(px(680.0), px(620.0)));
    let doc = MockDocData::new(
        "conflict.md",
        "local marker",
        Some(PathBuf::from("conflict.md")),
        true,
    );
    let document_id = doc.lock().expect("doc").document_id;
    let item = visual_cx.update(|_window, cx| {
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            Arc::clone(&doc),
            "live",
            None,
            cx,
        );
        workbench.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(item.clone().into_any(), cx)
                .expect("open item");
        });
        item
    });
    let editor_focus = visual_cx.update(|window, cx| {
        let handle = item.view_entity.focus_handle(cx);
        window.focus(&handle, cx);
        window.draw(cx).clear(cx);
        handle
    });

    let open_conflict = |workbench: &gpui::Entity<Workbench>, cx: &mut gpui::App| {
        workbench.update(cx, |wb, cx| {
            wb.open_modal(
                ModalDialogState::ExternalConflict(ExternalConflictModal {
                    document_id,
                    target_path: PathBuf::from("conflict.md"),
                    message: "changed on disk".into(),
                }),
                cx,
            );
        });
    };
    visual_cx.update(|window, cx| {
        open_conflict(&workbench, cx);
        window.draw(cx).clear(cx);
    });
    assert_eq!(focused_modal_control(&workbench, visual_cx), Some("cancel"));
    visual_cx.update(|window, _cx| {
        assert!(
            !editor_focus.is_focused(window),
            "opening conflict modal must take focus away from the editor"
        );
    });

    let cancel_bounds_focused = visual_cx
        .debug_bounds("wb-modal-conflict-cancel")
        .expect("focused cancel bounds");
    visual_cx.simulate_keystrokes("tab");
    assert_eq!(focused_modal_control(&workbench, visual_cx), Some("reload"));
    draw_modal_frame(visual_cx);
    let cancel_bounds_blurred = visual_cx
        .debug_bounds("wb-modal-conflict-cancel")
        .expect("blurred cancel bounds");
    assert_eq!(
        cancel_bounds_focused, cancel_bounds_blurred,
        "focus ring must not change the button box geometry"
    );
    visual_cx.simulate_keystrokes("tab");
    assert_eq!(
        focused_modal_control(&workbench, visual_cx),
        Some("save_as")
    );
    visual_cx.simulate_keystrokes("tab");
    assert_eq!(
        focused_modal_control(&workbench, visual_cx),
        Some("overwrite")
    );
    visual_cx.simulate_keystrokes("tab");
    assert_eq!(focused_modal_control(&workbench, visual_cx), Some("cancel"));
    visual_cx.simulate_keystrokes("shift-tab");
    assert_eq!(
        focused_modal_control(&workbench, visual_cx),
        Some("overwrite")
    );
    visual_cx.simulate_keystrokes("tab");
    assert_eq!(focused_modal_control(&workbench, visual_cx), Some("cancel"));
    assert!(
        item.state
            .lock()
            .expect("state")
            .received_key_downs
            .is_empty(),
        "keys sent to the focused modal must never reach the obscured editor"
    );

    // Default focus is on Cancel: Enter only closes the dialog, neither reloading nor overwriting the disk.
    visual_cx.simulate_keystrokes("enter");
    visual_cx.run_until_parked();
    visual_cx.update(|window, cx| {
        assert!(!workbench.read(cx).overlays().has_modal());
        assert!(editor_focus.is_focused(window));
    });
    assert_eq!(doc.lock().expect("doc").save_count, 0);
    assert!(
        item.state
            .lock()
            .expect("state")
            .received_commands
            .is_empty()
    );

    // Only after explicitly tabbing to Reload does Enter trigger the focused button, without writing to disk.
    visual_cx.update(|window, cx| {
        open_conflict(&workbench, cx);
        window.draw(cx).clear(cx);
    });
    visual_cx.simulate_keystrokes("tab");
    assert_eq!(focused_modal_control(&workbench, visual_cx), Some("reload"));
    visual_cx.simulate_keystrokes("enter");
    visual_cx.run_until_parked();
    visual_cx.update(|window, cx| {
        assert!(!workbench.read(cx).overlays().has_modal());
        assert!(editor_focus.is_focused(window));
    });
    let commands = item.state.lock().expect("state").received_commands.clone();
    assert_eq!(
        commands,
        vec![DocumentCommand::Custom(
            "document:reload_from_disk".to_owned()
        )]
    );
    assert_eq!(doc.lock().expect("doc").save_count, 0);

    // Esc cancels and restores the original focus, still without triggering the underlying editor.
    visual_cx.update(|window, cx| {
        open_conflict(&workbench, cx);
        window.draw(cx).clear(cx);
    });
    visual_cx.simulate_keystrokes("escape");
    visual_cx.update(|window, cx| {
        assert!(!workbench.read(cx).overlays().has_modal());
        assert!(editor_focus.is_focused(window));
    });
    assert_eq!(doc.lock().expect("doc").save_count, 0);
    assert!(
        item.state
            .lock()
            .expect("state")
            .received_key_downs
            .is_empty()
    );
}

#[path = "overlay_stack_exclusivity/focus_and_wheel.rs"]
mod focus_and_wheel;
