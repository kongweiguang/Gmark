// @author kongweiguang

//! Untitled-document format-switch transaction engine, searchable picker, SaveAs extension coordination, and batch-replacement regression tests.

#[allow(dead_code)]
use crate::common;
#[path = "untitled_format_switch/fixture.rs"]
mod fixture;
#[path = "untitled_format_switch/recovery_and_picker.rs"]
mod recovery_and_picker;

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, atomic::Ordering};

use gmark_application::OpenPolicySnapshot;
use gmark_document_core::FormatId;
use gmark_plugin_sdk::{DocumentCommand, PaneItemHandle, UntitledTarget};
use gmark_ui::extensions::OpenPolicyGlobal;
use gmark_workbench::{
    NoticeLevel, PaneSplitDirection, PaneTabEntry, PaneTree, SaveAsPromptRequest, TabId,
    TransientOverlayState, Workbench,
};
use gpui::{AppContext as _, InteractiveElement as _, TestAppContext, px, size};

use common::init_test_app;
use fixture::{SwitchablePaneItem, build_factories, make_shared_doc, sel};

/// T04: atomic switch across 3 splits sharing the same untitled document, preserving TabId, order, pinned state, and independent selections.
#[gpui::test]
fn t04_three_split_panes_switch_atomically_preserving_ids_order_pin_and_selections(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let (doc, lease) = make_shared_doc("Untitled", "# hello\nworld\n");
    let (factories, structured) = build_factories(Arc::clone(&doc), None);
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::with_factories(factories, cx));

    let (p1, t1, p2, t2, p3, t3, sel1, sel2, sel3) = vcx.update(|window, cx| {
        let item1 = SwitchablePaneItem::new_with_lease(
            FormatId::MARKDOWN,
            Arc::clone(&doc),
            lease,
            "source",
            cx,
        );
        let sel1 = sel(0, 3);
        item1.state.lock().expect("state").selection = Some(sel1);
        let p1 = wb.read(cx).focused_pane_id();
        let t1 = wb.update(cx, |wb, cx| {
            wb.open_item_in_pane(p1, item1.into_any(), true, cx)
                .expect("open pane1")
        });
        let (other_doc, other_lease) = make_shared_doc("Sibling", "keep me");
        let sibling = SwitchablePaneItem::new_with_lease(
            FormatId::PLAIN_TEXT,
            other_doc,
            other_lease,
            "source",
            cx,
        );
        let _ = wb.update(cx, |wb, cx| {
            wb.open_item_in_pane(p1, sibling.into_any(), false, cx)
                .expect("open sibling")
        });

        let (p2, t2_opt) = wb.update(cx, |wb, cx| {
            wb.split_focused(PaneSplitDirection::Right, true, None, window, cx)
                .expect("split 2")
        });
        let t2 = t2_opt.expect("tab 2");
        let (p3, t3_opt) = wb.update(cx, |wb, cx| {
            wb.split_focused(PaneSplitDirection::Down, true, None, window, cx)
                .expect("split 3")
        });
        let t3 = t3_opt.expect("tab 3");
        let (sel2, sel3) = (sel(2, 5), sel(6, 10));
        let item2 = wb
            .read(cx)
            .pane_tree()
            .tab(p2, t2)
            .expect("tab 2")
            .item
            .clone();
        item2.restore_source_selection(sel2, cx);
        let item3 = wb
            .read(cx)
            .pane_tree()
            .tab(p3, t3)
            .expect("tab 3")
            .item
            .clone();
        item3.restore_source_selection(sel3, cx);
        (p1, t1, p2, t2, p3, t3, sel1, sel2, sel3)
    });

    // Verify PaneTree::replace_tab_items atomically preserves pinned flags, order, and recovery_id, with zero mutation on bad targets.
    vcx.update(|_window, cx| {
        let mut tree = PaneTree::new();
        let pane = tree.focused_pane();
        let (doc_p, lease_p1) = make_shared_doc("Pinned", "body");
        let item_old = SwitchablePaneItem::new_with_lease(
            FormatId::MARKDOWN,
            Arc::clone(&doc_p),
            lease_p1,
            "source",
            cx,
        );
        let tab_id = TabId::new();
        let recovery_uuid = uuid::Uuid::new_v4();
        let mut entry = PaneTabEntry::with_id(tab_id, item_old.into_any(), true);
        entry.recovery_id = Some(recovery_uuid);
        tree.insert_tab(pane, entry, true).expect("insert pinned");

        let lease_p2 = doc_p.lock().expect("doc").handle.lease();
        let item_new = SwitchablePaneItem::new_with_lease(
            FormatId::JSON,
            Arc::clone(&doc_p),
            lease_p2,
            "source",
            cx,
        );
        assert!(
            tree.replace_tab_items(vec![
                (pane, tab_id, item_new.clone().into_any()),
                (pane, TabId::new(), item_new.clone().into_any()),
            ])
            .is_err()
        );
        assert_eq!(
            tree.tab(pane, tab_id).expect("old").item.format_id(),
            FormatId::MARKDOWN
        );

        let old = tree
            .replace_tab_items(vec![(pane, tab_id, item_new.into_any())])
            .expect("atomic replace");
        assert_eq!(old.len(), 1);
        let replaced = tree.tab(pane, tab_id).expect("replaced");
        assert_eq!(replaced.item.format_id(), FormatId::JSON);
        assert!(replaced.pinned);
        assert_eq!(replaced.recovery_id, Some(recovery_uuid));
    });

    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            let res = wb.dispatch_document_command(
                DocumentCommand::SetUntitledTarget(UntitledTarget::Format(FormatId::JSON)),
                window,
                cx,
            );
            assert_eq!(res, gmark_workbench::CommandDispatchResult::Handled);
        });
    });

    vcx.read(|cx| {
        let wb_ref = wb.read(cx);
        for (pid, tid, expected_sel) in [(p1, t1, sel1), (p2, t2, sel2), (p3, t3, sel3)] {
            let entry = wb_ref.pane_tree().tab(pid, tid).expect("tab preserved");
            assert_eq!(entry.item.format_id(), FormatId::JSON);
            assert_eq!(entry.item.current_source_selection(cx), Some(expected_sel));
        }
        assert_eq!(
            wb_ref.pane_tree().pane(p1).expect("p1").tabs()[0].tab_id,
            t1
        );
        assert!(structured.min_observed_leases.load(Ordering::Acquire) > 0);
        let doc_guard = doc.lock().expect("doc");
        assert_eq!(
            doc_guard.handle.lock().expect("ctrl").session().format_id(),
            &FormatId::JSON
        );
        assert_eq!(doc_guard.recovery_commits.len(), 1);
        assert_eq!(doc_guard.recovery_commits[0].0, FormatId::JSON);
    });
}

/// T05: when the 2nd candidate factory fails to build, everything rolls back: old tabs, recovery records, and the underlying format suffer zero damage.
#[gpui::test]
fn t05_second_candidate_factory_failure_rolls_back_atomically(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (doc, lease) = make_shared_doc("Untitled", "key=value");
    let (factories, _) = build_factories(Arc::clone(&doc), Some(2));
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::with_factories(factories, cx));

    let (p1, t1, p2, t2) = vcx.update(|window, cx| {
        let item = SwitchablePaneItem::new_with_lease(
            FormatId::MARKDOWN,
            Arc::clone(&doc),
            lease,
            "source",
            cx,
        );
        let p1 = wb.read(cx).focused_pane_id();
        let t1 = wb.update(cx, |wb, cx| {
            wb.open_item_in_pane(p1, item.into_any(), true, cx)
                .expect("open")
        });
        let (p2, t2_opt) = wb.update(cx, |wb, cx| {
            wb.split_focused(PaneSplitDirection::Right, true, None, window, cx)
                .expect("split")
        });
        (p1, t1, p2, t2_opt.expect("t2"))
    });

    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            let res = wb.dispatch_document_command(
                DocumentCommand::SetUntitledTarget(UntitledTarget::Format(FormatId::JSON)),
                window,
                cx,
            );
            assert_eq!(res, gmark_workbench::CommandDispatchResult::Ignored);
            assert_eq!(
                wb.last_notice().map(|(l, _)| *l),
                Some(NoticeLevel::Warning)
            );
        });
    });

    vcx.read(|cx| {
        let wb_ref = wb.read(cx);
        assert_eq!(
            wb_ref.pane_tree().tab(p1, t1).expect("t1").item.format_id(),
            FormatId::MARKDOWN
        );
        assert_eq!(
            wb_ref.pane_tree().tab(p2, t2).expect("t2").item.format_id(),
            FormatId::MARKDOWN
        );
        let doc_guard = doc.lock().expect("doc");
        assert!(doc_guard.recovery_commits.is_empty());
        assert_eq!(
            doc_guard.handle.lock().expect("ctrl").session().format_id(),
            &FormatId::MARKDOWN
        );
    });
}

/// T10: a pending SaveAs, uncommitted inline edits, and extra cross-window leases should all block the format switch with a warning.
#[gpui::test]
fn t10_blockers_prevent_format_switch_cleanly(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (doc, lease) = make_shared_doc("Untitled", "hello");
    let (factories, _) = build_factories(Arc::clone(&doc), None);
    let (wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::with_factories(factories, cx);
        wb.set_on_save_as_request(Arc::new(|_req, _w, _cx| {}));
        wb
    });

    let item = vcx.update(|_window, cx| {
        let item = SwitchablePaneItem::new_with_lease(
            FormatId::MARKDOWN,
            Arc::clone(&doc),
            lease,
            "source",
            cx,
        );
        wb.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(item.clone().into_any(), cx)
                .expect("open");
        });
        item
    });

    item.state.lock().expect("state").pending_inline_edit = true;
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::SetUntitledTarget(UntitledTarget::Format(FormatId::JSON)),
                    window,
                    cx
                ),
                gmark_workbench::CommandDispatchResult::Ignored
            );
        });
    });
    item.state.lock().expect("state").pending_inline_edit = false;

    let extra_lease = doc.lock().expect("doc").handle.lease();
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::SetUntitledTarget(UntitledTarget::Format(FormatId::JSON)),
                    window,
                    cx
                ),
                gmark_workbench::CommandDispatchResult::Ignored
            );
        });
    });
    drop(extra_lease);

    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            let _ = wb.dispatch_document_command(DocumentCommand::SaveAs, window, cx);
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::SetUntitledTarget(UntitledTarget::Format(FormatId::JSON)),
                    window,
                    cx
                ),
                gmark_workbench::CommandDispatchResult::Ignored
            );
        });
    });

    vcx.read(|cx| {
        assert_eq!(
            wb.read(cx).focused_item().expect("focused").format_id(),
            FormatId::MARKDOWN
        )
    });
}

/// T14: after the picker opens, target switching/plugin disabling both refuse execution with a warning.
#[gpui::test]
fn t14_stale_picker_target_and_disabled_plugin_are_rejected(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (doc_a, lease_a) = make_shared_doc("UntitledA", "aaa");
    let (doc_b, lease_b) = make_shared_doc("UntitledB", "bbb");
    let (factories, _) = build_factories(Arc::clone(&doc_a), None);
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::with_factories(factories, cx));

    let (pane, tab_b) = vcx.update(|window, cx| {
        let pane = wb.read(cx).focused_pane_id();
        let item_a = SwitchablePaneItem::new_with_lease(
            FormatId::MARKDOWN,
            Arc::clone(&doc_a),
            lease_a,
            "source",
            cx,
        );
        let item_b = SwitchablePaneItem::new_with_lease(
            FormatId::MARKDOWN,
            Arc::clone(&doc_b),
            lease_b,
            "source",
            cx,
        );
        wb.update(cx, |wb, cx| {
            wb.open_item_in_pane(pane, item_a.into_any(), true, cx)
                .expect("open A");
            assert!(wb.open_active_language_picker(window, cx));
            let tab_b = wb
                .open_item_in_pane(pane, item_b.into_any(), true, cx)
                .expect("open B");
            (pane, tab_b)
        })
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_keystrokes("enter");
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    vcx.read(|cx| {
        let wb_ref = wb.read(cx);
        assert_eq!(
            wb_ref
                .pane_tree()
                .tab(pane, tab_b)
                .expect("tab_b")
                .item
                .format_id(),
            FormatId::MARKDOWN
        );
        assert_eq!(
            wb_ref.last_notice().map(|(l, _)| *l),
            Some(NoticeLevel::Warning)
        );
    });

    let mut disabled = BTreeSet::new();
    disabled.insert("gmark.structured".to_owned());
    vcx.update(|window, cx| {
        cx.set_global(OpenPolicyGlobal::from_snapshot(OpenPolicySnapshot {
            disabled_plugins: disabled,
            ..OpenPolicySnapshot::default()
        }));
        wb.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::SetUntitledTarget(UntitledTarget::Format(FormatId::JSON)),
                    window,
                    cx
                ),
                gmark_workbench::CommandDispatchResult::Ignored
            );
        });
    });
}

/// The SaveAs default file name should respect `suggested_save_extension` (e.g. `Untitled.rs` overriding `Untitled.txt`).
#[gpui::test]
fn save_as_default_filename_uses_suggested_extension_for_untitled_doc(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (doc, lease) = make_shared_doc("Untitled", "fn main() {}");
    doc.lock().expect("doc").suggested_ext = Some("rs".to_owned());
    let (factories, _) = build_factories(Arc::clone(&doc), None);
    let captured = Arc::new(Mutex::new(Vec::<SaveAsPromptRequest>::new()));
    let cap_clone = Arc::clone(&captured);
    let (wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::with_factories(factories, cx);
        wb.set_on_save_as_request(Arc::new(move |req, _w, _cx| {
            cap_clone.lock().expect("lock").push(req);
        }));
        wb
    });

    vcx.update(|window, cx| {
        let item = SwitchablePaneItem::new_with_lease(
            FormatId::PLAIN_TEXT,
            Arc::clone(&doc),
            lease,
            "source",
            cx,
        );
        wb.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(item.into_any(), cx)
                .expect("open");
            let _ = wb.dispatch_document_command(DocumentCommand::SaveAs, window, cx);
        });
    });
    vcx.run_until_parked();
    assert_eq!(
        captured
            .lock()
            .expect("lock")
            .last()
            .map(|r| r.suggested_name.as_str()),
        Some("Untitled.rs")
    );
}

/// Searchable picker filtering, empty state, Space not mis-confirming, Enter on an empty list having no side effects, Escape closing and restoring focus.
#[gpui::test]
fn searchable_picker_filters_handles_space_empty_enter_and_escape(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (doc, lease) = make_shared_doc("Untitled", "<svg/>");
    let (factories, _) = build_factories(Arc::clone(&doc), None);
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::with_factories(factories, cx));
    vcx.simulate_resize(size(px(960.0), px(700.0)));

    let editor_focus = vcx.update(|window, cx| {
        let item = SwitchablePaneItem::new_with_lease(
            FormatId::SVG,
            Arc::clone(&doc),
            lease,
            "preview",
            cx,
        );
        let focus = item.focus_handle(cx);
        wb.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(item.into_any(), cx)
                .expect("open");
            window.focus(&focus, cx);
            assert!(wb.open_active_language_picker(window, cx));
        });
        window.draw(cx).clear(cx);
        focus
    });

    assert!(matches!(
        wb.read_with(vcx, |wb, _| wb.overlays().transient().cloned()),
        Some(TransientOverlayState::StatusPicker(p)) if p.searchable && p.category.as_ref() == "document_format"
    ));

    vcx.simulate_keystrokes("space");
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(wb.read_with(vcx, |wb, _| wb.overlays().transient().is_some()));

    vcx.simulate_keystrokes("zzz_no_match_999");
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(vcx.debug_bounds("wb-status-picker-empty").is_some());
    vcx.simulate_keystrokes("enter");
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(wb.read_with(vcx, |wb, _| wb.overlays().transient().is_some()));

    vcx.simulate_keystrokes("escape");
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(wb.read_with(vcx, |wb, _| wb.overlays().transient().is_none()));
    assert!(vcx.update(|window, cx| window.focused(cx) == Some(editor_focus)));
}
