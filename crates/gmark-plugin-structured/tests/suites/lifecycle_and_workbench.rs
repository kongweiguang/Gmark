// @author kongweiguang

//! GPUI lifecycle & Workbench integration tests for `StructuredPaneItemHandle`:
//! - Strict `can_detach` guards (`Saving`, `Reloading`, `ActiveIme` on structured `TextInput`);
//! - `fork_view` acquiring independent `DocumentLease` & view mode without cross-view broadcast;
//! - `discard_unsaved` lease-count guard & `checkpoint_discarded_recovery`;
//! - Real `Workbench` multi-pane focus routing, outline, status bar, and accessibility snapshots.

use crate::common;

use std::sync::Arc;

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_structured::{StructuredOpenOptions, StructuredPluginFactory, StructuredViewMode};
use gmark_ui::accessibility::AccessibilityMode;
use gmark_workbench::{
    CommandDispatchResult, DetachGuard, DiscardOutcome, DocumentCommand, DocumentOpenRequest,
    PaneItemHandle as _, PaneSplitDirection, PluginFactoryRegistry, Workbench,
};
use gpui::{EntityInputHandler as _, TestAppContext};
use tempfile::TempDir;

use common::init_test_app;

#[gpui::test]
fn detach_guard_fork_view_independent_modes_and_workbench_integration(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let recovery_dir = dir.path().join("recovery");
    let json_path = dir.path().join("doc.json");
    let csv_path = dir.path().join("table.csv");
    std::fs::write(&json_path, "{\"title\":\"root\",\"items\":[1,2]}\n").expect("write json");
    std::fs::write(&csv_path, "col1,col2\nx,y\n").expect("write csv");

    let options = StructuredOpenOptions {
        recovery_dir: Some(recovery_dir),
        ..StructuredOpenOptions::default()
    };
    let factory = StructuredPluginFactory::new(options.clone());
    let mut registry = PluginFactoryRegistry::new();
    registry
        .register(Arc::new(StructuredPluginFactory::new(options)))
        .expect("register structured factory");
    let registry = Arc::new(registry);

    let (workbench, visual_cx) =
        cx.add_window_view(|_window, cx| Workbench::with_factories(Arc::clone(&registry), cx));

    let (pane_left, pane_right, json_handle, forked_any, csv_handle) =
        visual_cx.update(|window, cx| {
            let json_handle = factory
                .create_structured_handle(
                    DocumentOpenRequest::for_path(
                        FormatId::JSON,
                        json_path.clone(),
                        OpenEntryPoint::WorkspaceTree,
                    ),
                    cx,
                )
                .expect("open json");
            let csv_handle = factory
                .create_structured_handle(
                    DocumentOpenRequest::for_path(
                        FormatId::CSV,
                        csv_path.clone(),
                        OpenEntryPoint::WorkspaceTree,
                    ),
                    cx,
                )
                .expect("open csv");
            let forked_any = json_handle.fork_view(window, cx).expect("fork json view");

            let (left, right) = workbench.update(cx, |wb, cx| {
                let left = wb.focused_pane_id();
                wb.open_item_in_pane(left, json_handle.clone().into_any(), true, cx)
                    .expect("mount json");
                let (right, _) = wb
                    .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                    .expect("split right");
                wb.open_item_in_pane(right, forked_any.clone(), true, cx)
                    .expect("mount fork");
                wb.open_item_in_pane(right, csv_handle.clone().into_any(), false, cx)
                    .expect("mount csv");
                (left, right)
            });
            (left, right, json_handle, forked_any, csv_handle)
        });

    // Verify independent leases, view IDs, and independent view modes (no broadcast overwrite).
    visual_cx.update(|window, cx| {
        assert_eq!(
            json_handle.shared_document_id(cx),
            forked_any.shared_document_id(cx)
        );
        let doc = json_handle
            .surface()
            .read(cx)
            .source_surface()
            .read(cx)
            .document()
            .clone();
        assert_eq!(doc.lease_count(), 2);

        // Switch forked view to Split while original remains Structure.
        assert_eq!(
            forked_any.dispatch_command(DocumentCommand::SetViewMode("split".into()), window, cx),
            CommandDispatchResult::Handled
        );
        assert_eq!(
            json_handle.surface().read(cx).view_mode(),
            StructuredViewMode::Live
        );
        assert_eq!(
            forked_any.serialize_view_state(cx).view_mode.as_deref(),
            Some("split")
        );

        // Make shared doc dirty -> discard_unsaved(1) must report LeaseMismatch; discard_unsaved(2) succeeds.
        doc.replace_range(0..1, "{").expect("edit");
        assert!(json_handle.is_dirty(cx));
        assert!(matches!(
            json_handle.discard_unsaved(1, cx).expect("discard 1"),
            DiscardOutcome::LeaseMismatch {
                expected_owned_leases: 1,
                actual_total_leases: 2
            }
        ));
        assert!(matches!(
            json_handle.discard_unsaved(2, cx).expect("discard 2"),
            DiscardOutcome::Discarded {
                discarded_dirty: true,
                ..
            }
        ));
        json_handle
            .checkpoint_discarded_recovery(cx)
            .expect("checkpoint discarded recovery");
    });

    // Strict can_detach guards: Saving, Reloading, and ActiveIme inside structured TextInput.
    visual_cx.update(|window, cx| {
        assert_eq!(json_handle.can_detach(cx), DetachGuard::Allowed);
        let src = json_handle.surface().read(cx).source_surface().clone();
        src.update(cx, |s, cx| s.set_saving(true, cx));
        assert_eq!(json_handle.can_detach(cx), DetachGuard::Saving);
        src.update(cx, |s, cx| {
            s.set_saving(false, cx);
            s.set_reloading(true, cx);
        });
        assert_eq!(json_handle.can_detach(cx), DetachGuard::Reloading);
        src.update(cx, |s, cx| s.set_reloading(false, cx));

        let filter_input = json_handle
            .surface()
            .read(cx)
            .json_graph_state()
            .expect("graph")
            .filter_input
            .clone();
        filter_input.update(cx, |input, cx| {
            let focus = gpui::Focusable::focus_handle(input, cx);
            window.focus(&focus, cx);
            input.composition_started(window, cx);
            input.replace_and_mark_text_in_range(None, "zh", None, window, cx);
        });
        assert_eq!(json_handle.can_detach(cx), DetachGuard::ActiveIme);
        filter_input.update(cx, |input, cx| {
            input.composition_ended(gpui::CompositionEnd::Cancelled, window, cx);
        });
        assert_eq!(json_handle.can_detach(cx), DetachGuard::Allowed);
    });

    // Workbench focus routing, outline, status bar, and accessibility snapshot checks.
    visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.focus_pane(pane_left, window, cx).expect("focus left");
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::ToggleViewMode, window, cx),
                CommandDispatchResult::Handled
            );
        });
        assert_eq!(
            json_handle.surface().read(cx).view_mode(),
            StructuredViewMode::Split
        );
        assert_eq!(
            forked_any.accessibility_snapshot(cx).mode,
            AccessibilityMode::Split
        );
        assert!(!json_handle.outline_contribution(cx).entries.is_empty());
        assert!(!csv_handle.outline_contribution(cx).entries.is_empty());
        assert_eq!(
            json_handle
                .status_bar_contribution(cx)
                .mode_label
                .as_ref()
                .map(|s| s.as_ref()),
            Some("Split")
        );
        let _ = pane_right;
    });
}
